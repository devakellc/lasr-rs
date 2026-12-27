//! The rules of 4.5 of the specification written out over all points at once,
//! without what the product builds on: a merged raster of chunks by file, by
//! grid and by query, and the file of each chunk, are those of the model. The
//! model of the review of P2b-1.

use std::collections::BTreeMap;

use lasrust_core::{BoundingBox, NODATA, ReadTiles, Scaling};
use lasrust_engine::pipeline::Query;
use lasrust_engine::plan::{self, Chunk, Chunks, Core, Cutting};

use super::engine::{How, Points, Raster, Source, cells_of, merged, of_file};
use super::random::Rng;

/// Edges: west, south, east, north.
type Edges = [f64; 4];

fn edges(b: &BoundingBox) -> Edges {
    [b.xmin(), b.ymin(), b.xmax(), b.ymax()]
}

/// An aligned grid (DM-28).
struct Lines {
    west: f64,
    north: f64,
    ncols: i64,
    nrows: i64,
    res: f64,
}

/// DM-29.
fn snap(q: f64) -> i64 {
    let near = q.round();
    let snapped = if (q - near).abs() < 1e-6 {
        near
    } else {
        q.floor()
    };
    snapped as i64
}

impl Lines {
    fn around([west, south, east, north]: Edges, res: f64) -> Self {
        let line = |v: f64| ((v - res / 2.0) / res).round() * res;
        let (west, south) = (line(west), line(south));
        let (east, north) = (line(east) + res, line(north) + res);
        Self {
            west,
            north,
            ncols: ((east - west) / res).round() as i64,
            nrows: ((north - south) / res).round() as i64,
            res,
        }
    }

    fn holds(&self, (row, col): (i64, i64)) -> bool {
        (0..self.nrows).contains(&row) && (0..self.ncols).contains(&col)
    }

    fn cell(&self, x: f64, y: f64) -> (i64, i64) {
        (
            snap((self.north - y) / self.res),
            snap((x - self.west) / self.res),
        )
    }

    /// With the points of the last lines in the last row and column.
    fn cell_with_edges(&self, x: f64, y: f64) -> (i64, i64) {
        let (row, col) = self.cell(x, y);
        let last = |at: i64, count: i64| if at == count { at - 1 } else { at };
        (last(row, self.nrows), last(col, self.ncols))
    }

    /// The cells that the window of a point meets (FX-15).
    fn window(&self, x: f64, y: f64, half: f64) -> Vec<(i64, i64)> {
        let floor = |v: f64| (v / self.res).floor() as i64;
        let rows = floor(self.north - y - half)..=floor(self.north - y + half);
        let cols = floor(x - half - self.west)..=floor(x + half - self.west);
        rows.flat_map(|row| cols.clone().map(move |col| (row, col)))
            .collect()
    }
}

/// The Z of the points of each cell.
type Cells = BTreeMap<(i64, i64), Vec<f64>>;

fn value(method: &str, z: &[f64]) -> f32 {
    let value = match method {
        "max" => z.iter().copied().fold(f64::MIN, f64::max),
        "min" => z.iter().copied().fold(f64::MAX, f64::min),
        "count" => z.len() as f64,
        "z_mean" => z.iter().sum::<f64>() / z.len() as f64,
        other => unreachable!("{other}"),
    };
    value as f32
}

fn compare(found: &dyn ReadTiles, lines: &Lines, cells: &Cells, what: &str) {
    let grid = found.grid();
    let size = (i64::from(grid.nrows()), i64::from(grid.ncols()));
    assert_eq!(size, (lines.nrows, lines.ncols), "{what}");
    assert_eq!(
        (grid.xmin(), grid.ymax()),
        (lines.west, lines.north),
        "{what}"
    );
    assert!(cells.keys().all(|&at| lines.holds(at)), "{what}: the model");
    for band in 0..found.band_count() {
        let method = found.band_name(band);
        for (i, &v) in (0..).zip(&cells_of(found, band)) {
            let at = (i / lines.ncols, i % lines.ncols);
            let expected = cells.get(&at).map_or(NODATA, |z| value(method, z));
            assert_eq!(v, expected, "{what}: {method} in {at:?}");
        }
    }
}

/// Files that hold their points tightly, and all points.
fn files(r: &mut Rng, res: f64) -> (Vec<Source>, Vec<plan::Source>, Vec<[f64; 3]>) {
    let places = [
        0.0,
        1000.0,
        -1000.0,
        -12.3,
        625_000.0,
        -7_654_321.0,
        9_999_999.0,
    ];
    let at = [0, 1].map(|_| r.pick(&places));
    let side = r.pick(&[10.0, res * 8.0, res * 7.5, res * 20.0]);
    let (mut sources, mut declared, mut all) = (Vec::new(), Vec::new(), Vec::new());
    for file in 0..1 + r.below(5) {
        let scale = r.pick(&[0.01, 0.001, 0.1, 0.25]);
        let scaling = at.map(|at: f64| Scaling::new(scale, at.round()).unwrap());
        let tile = at.map(|at| at + side * r.below(3) as f64);
        let mut points = Points {
            scaling,
            x: Vec::new(),
            y: Vec::new(),
            values: BTreeMap::new(),
        };
        let (mut z, mut around) = (Vec::new(), [f64::MAX, f64::MAX, f64::MIN, f64::MIN]);
        for _ in 0..1 + r.below(80) {
            let p = tile.map(|from| {
                let v = match r.below(4) {
                    // On a cell line, on an edge of the tile, or anywhere.
                    0 => ((from / res).floor() + r.below(9) as f64) * res,
                    1 => from + side * r.below(2) as f64,
                    _ => from + side * r.below(1000) as f64 / 1000.0,
                };
                v.clamp(from, from + side)
            });
            let stored = [0, 1].map(|axis| scaling[axis].stored(p[axis]).unwrap());
            let [x, y] = [0, 1].map(|axis| scaling[axis].coordinate(stored[axis]));
            points.x.push(stored[0]);
            points.y.push(stored[1]);
            z.push(r.below(400) as f64 / 4.0 - 20.0);
            all.push([x, y, z[z.len() - 1]]);
            around = [
                around[0].min(x),
                around[1].min(y),
                around[2].max(x),
                around[3].max(y),
            ];
        }
        points.values.insert("Z".into(), z);
        declared.push(plan::Source {
            stem: format!("f{file}"),
            bounds: BoundingBox::new(around[0], around[1], around[2], around[3]).unwrap(),
        });
        sources.push(vec![points]);
    }
    (sources, declared, all)
}

fn how(r: &mut Rng, chunks: &Chunks) -> How {
    How {
        product: r.below(2) == 0,
        order: r.shuffled(chunks.len()),
        threads: r.pick(&[1, 4, 8]),
        batch: r.pick(&[0, 0, 3]),
        limit: r.pick(&[None, None, None, Some(0)]),
        independent: false,
    }
}

fn check(seed: u64) {
    let r = &mut Rng(seed ^ 0xab_cdef);
    let res = r.pick(&[0.1, 0.3, 7.0, 0.7, 1.0, 0.05, 2.0, 1.0 / 3.0]);
    let raster = match r.below(3) {
        0 => Raster::new(res, res, &["max", "min", "count"]),
        1 => Raster::new(res, res, &["z_mean", "count", "max"]),
        _ => Raster::new(res, res * r.pick(&[1.5, 3.0, 4.2]), &["z_mean", "count"]),
    };
    let half = ((raster.window - res) / 2.0).max(0.0);
    let (sources, declared, all) = files(r, res);
    let catalog = Chunks::new(declared.clone(), &Cutting::default()).unwrap();
    let lines = Lines::around(edges(&catalog.bounds()), res);
    let mut cells = Cells::new();
    for &[x, y, z] in &all {
        let of_point = match half > 0.0 {
            true => lines.window(x, y, half),
            false => vec![lines.cell_with_edges(x, y)],
        };
        for at in of_point {
            if half == 0.0 || lines.holds(at) {
                cells.entry(at).or_default().push(z);
            }
        }
    }
    for chunk in [0.0, r.pick(&[5.0, 3.7, 10.0]) * res.max(0.5)] {
        let mut chunks = |per_chunk: bool| {
            let cutting = Cutting {
                chunk,
                buffer: raster.buffer(r.pick(&[0.0, 1.0]), false, per_chunk),
                ..Cutting::default()
            };
            Chunks::new(declared.clone(), &cutting).unwrap()
        };
        let (merging, writing) = (chunks(false), chunks(true));
        let how = how(r, &merging);
        let found = merged(&merging, &sources, &raster, &how);
        let what = format!("seed {seed}, chunks of {chunk}, {raster:?}, {how:?}");
        compare(&found, &lines, &cells, &what);
        for chunk in writing.iter() {
            if chunk.core().bounds().is_some() {
                let what = format!("{what}, the file of {}", chunk.name());
                file(&writing, &chunk, &sources, &raster, half, &what);
            }
        }
    }
    if half == 0.0 {
        queries(r, &raster, &sources, &declared, &all, seed);
    }
}

/// The cell of the file of a chunk for a point on its south or east line that `at`, beyond
/// it, does not write (D430): the last row or column, unless the file of another chunk that
/// reads the point has a cell of those that the lines leave to it.
fn onto_the_file(
    chunks: &Chunks,
    chunk: &Chunk,
    written: &Lines,
    [x, y]: [f64; 2],
    at: (i64, i64),
) -> Option<(i64, i64)> {
    let res = written.res;
    let is_on = |line: f64, v: f64| (line - v).abs() < 1e-6 * res;
    let south = written.north - written.nrows as f64 * res;
    let east = written.west + written.ncols as f64 * res;
    let (mut row, mut col) = at;
    if row == written.nrows && is_on(south, y) {
        row -= 1;
    }
    if col == written.ncols && is_on(east, x) {
        col -= 1;
    }
    if !written.holds((row, col)) {
        return None;
    }
    let others = chunks.iter().filter(|other| other.place() != chunk.place());
    for core in others.filter_map(|other| other.core().bounds()) {
        let core = edges(&core);
        let by = chunks.buffer().width();
        let reads =
            core[0] - by <= x && x <= core[2] + by && core[1] - by <= y && y <= core[3] + by;
        let file = Lines::around(core, res);
        let down = ((file.north - written.north) / res).round() as i64;
        let right = ((written.west - file.west) / res).round() as i64;
        let has = |cell: (i64, i64)| file.holds((cell.0 + down, cell.1 + right));
        let left = [at, (at.0, col), (row, at.1)];
        if reads && left.iter().any(|&cell| cell != (row, col) && has(cell)) {
            return None;
        }
    }
    Some((row, col))
}

/// The file of a chunk (DM-33): its points on its window with the cells of the
/// buffer, which are not written.
fn file(
    chunks: &Chunks,
    chunk: &Chunk,
    sources: &[Source],
    raster: &Raster,
    half: f64,
    what: &str,
) {
    let core = edges(&chunk.core().bounds().unwrap());
    let written = Lines::around(core, raster.res);
    let margin = (chunks.buffer().width() / raster.res).ceil();
    let more = 2 * margin as i64;
    let window = Lines {
        west: written.west - margin * raster.res,
        north: written.north + margin * raster.res,
        ncols: written.ncols + more,
        nrows: written.nrows + more,
        res: raster.res,
    };
    let reach = chunks.buffer().reach();
    let mut cells = Cells::new();
    for source in chunk.sources() {
        for points in &sources[source.index] {
            for (i, (&x, &y)) in points.x.iter().zip(&points.y).enumerate() {
                let x = points.scaling[0].coordinate(x);
                let y = points.scaling[1].coordinate(y);
                let [west, south, east, north] = core;
                if x < west - reach || x > east + reach || y < south - reach || y > north + reach {
                    continue;
                }
                let of_point = match half > 0.0 {
                    true => window.window(x, y, half),
                    false => vec![window.cell_with_edges(x, y)],
                };
                for (row, col) in of_point {
                    let at = (row - margin as i64, col - margin as i64);
                    let at = match written.holds(at) || half > 0.0 {
                        true => Some(at).filter(|&at| written.holds(at)),
                        false => onto_the_file(chunks, chunk, &written, [x, y], at),
                    };
                    if let Some(at) = at {
                        cells.entry(at).or_default().push(points.values["Z"][i]);
                    }
                }
            }
        }
    }
    let found = of_file(chunk, chunks, sources, raster).unwrap();
    compare(&found, &written, &cells, what);
}

/// Whether a point lies in a query grown by a distance.
fn within(query: &Query, x: f64, y: f64, by: f64) -> bool {
    match *query {
        Query::Circle {
            x: cx,
            y: cy,
            radius,
        } => (x - cx).powi(2) + (y - cy).powi(2) <= (radius + by).powi(2),
        Query::Rectangle(b) => {
            let [west, south, east, north] = edges(&b);
            x >= west - by && x <= east + by && y >= south - by && y <= north + by
        }
    }
}

fn box_of(query: &Query) -> Edges {
    match *query {
        Query::Circle { x, y, radius } => [x - radius, y - radius, x + radius, y + radius],
        Query::Rectangle(b) => edges(&b),
    }
}

/// Circles and rectangles (DM-27, DM-29 to DM-32).
fn queries(
    r: &mut Rng,
    raster: &Raster,
    sources: &[Source],
    declared: &[plan::Source],
    all: &[[f64; 3]],
    seed: u64,
) {
    let res = raster.res;
    let catalog = Chunks::new(declared.to_vec(), &Cutting::default()).unwrap();
    let bounds = edges(&catalog.bounds());
    let given: Vec<Query> = (0..1 + r.below(3))
        .map(|_| {
            let mut place = |low: f64, high: f64| {
                let v = low + (high - low) * (r.below(120) as f64 / 100.0 - 0.1);
                if r.below(2) == 0 {
                    (v / res).round() * res
                } else {
                    v
                }
            };
            let (x, y) = (place(bounds[0], bounds[2]), place(bounds[1], bounds[3]));
            if r.below(2) == 0 {
                let radius = res * r.pick(&[1.0, 2.0, 3.5, 5.0]);
                return Query::Circle { x, y, radius };
            }
            let [width, height] = [8.0, 6.0].map(|most| res * r.below(8) as f64 * most / 8.0);
            Query::Rectangle(BoundingBox::new(x, y, x + width, y + height).unwrap())
        })
        .collect();
    let cutting = Cutting {
        queries: &given,
        buffer: raster.buffer(r.pick(&[0.0, res, 2.5 * res]), true, false),
        ..Cutting::default()
    };
    let chunks = Chunks::new(declared.to_vec(), &cutting).unwrap();
    // The grid of DM-27.
    let mut around: Option<Edges> = None;
    for query in &given {
        let whole = box_of(query);
        let clipped = [
            whole[0].max(bounds[0]),
            whole[1].max(bounds[1]),
            whole[2].min(bounds[2]),
            whole[3].min(bounds[3]),
        ];
        if clipped[0] > clipped[2] || clipped[1] > clipped[3] {
            continue;
        }
        let corners = [(0, 1), (0, 3), (2, 1), (2, 3)];
        let covers = |(i, j): (usize, usize)| match *query {
            Query::Circle { x, y, radius } => (clipped[i] - x).hypot(clipped[j] - y) < radius,
            Query::Rectangle(_) => true,
        };
        let of_query = if corners.into_iter().all(covers) {
            clipped
        } else {
            whole
        };
        around = Some(around.map_or(of_query, |a| {
            [
                a[0].min(of_query[0]),
                a[1].min(of_query[1]),
                a[2].max(of_query[2]),
                a[3].max(of_query[3]),
            ]
        }));
    }
    let lines = Lines::around(around.unwrap_or(bounds), res);
    let mut cells = Cells::new();
    for chunk in chunks.iter() {
        // A point that several queries own counts for the first of them (D403).
        let earlier = chunks.iter().filter(|c| c.index() < chunk.index());
        let earlier: Vec<Query> = earlier.filter_map(|c| c.query()).collect();
        let is_new = |p: &[f64; 3]| !earlier.iter().any(|q| within(q, p[0], p[1], 0.0));
        let adds_up = raster.streams() && chunks.buffer().width() == 0.0;
        let of_chunk: Vec<[f64; 3]> = all
            .iter()
            .copied()
            .filter(|p| !adds_up || is_new(p))
            .collect();
        for (at, z) in of_query(&chunk, &chunks, raster, &lines, &of_chunk) {
            let cell = cells.entry(at).or_default();
            if adds_up || cell.is_empty() {
                cell.extend(z);
            }
        }
    }
    let how = how(r, &chunks);
    let found = merged(&chunks, sources, raster, &how);
    let what = format!("seed {seed}, {given:?}, {raster:?}, {how:?}");
    compare(&found, &lines, &cells, &what);
}

/// The points that the chunk of a query gives to the cells that it writes.
fn of_query(
    chunk: &Chunk,
    chunks: &Chunks,
    raster: &Raster,
    lines: &Lines,
    all: &[[f64; 3]],
) -> Cells {
    let mut cells = Cells::new();
    let (Some(core), Some(query)) = (chunk.core().bounds(), chunk.query()) else {
        return cells;
    };
    let core = edges(&core);
    let is_disc = matches!(chunk.core(), Core::Disc { .. });
    let origin = |window: &Lines| {
        let row = ((lines.north - window.north) / raster.res).round() as i64;
        let col = ((window.west - lines.west) / raster.res).round() as i64;
        (row, col)
    };
    let is_masked = is_disc && chunks.buffer().width() > 0.0;
    let circle = Lines::around(box_of(&query), raster.res);
    let is_blank = |(row, col): (i64, i64)| {
        let first = origin(&circle);
        let dx = (col - first.1) as f32 - circle.ncols as f32 / 2.0;
        let dy = (row - first.0) as f32 - circle.nrows as f32 / 2.0;
        is_masked && (dx * dx + dy * dy).sqrt() > circle.ncols as f32 / 2.0
    };
    let aligned = Lines::around(core, raster.res);
    let first = origin(&aligned);
    let north_west = lines.cell_with_edges(core[0], core[3]);
    let south_east = lines.cell_with_edges(core[2], core[1]);
    let writes = |(row, col): (i64, i64)| {
        aligned.holds((row - first.0, col - first.1))
            || !is_disc
                && (north_west.0..=south_east.0).contains(&row)
                && (north_west.1..=south_east.1).contains(&col)
    };
    let reach = chunks.buffer().reach();
    let around = Query::Rectangle(BoundingBox::new(core[0], core[1], core[2], core[3]).unwrap());
    let grown = if is_disc { query } else { around };
    for &[x, y, z] in all {
        let inside = within(&query, x, y, 0.0);
        let at = if inside {
            lines.cell_with_edges(x, y)
        } else {
            lines.cell(x, y)
        };
        let counts = match raster.streams() && chunks.buffer().width() == 0.0 {
            true => inside,
            false => within(&grown, x, y, reach) && lines.holds(at) && writes(at),
        };
        if counts && !is_blank(at) {
            cells.entry(at).or_default().push(z);
        }
    }
    cells
}

#[test]
fn rasters_are_those_of_the_rules_written_out() {
    (0..3).for_each(check);
}

#[test]
#[ignore = "takes minutes without optimizations"]
fn large_fixtures_many_rasters_are_those_of_the_rules_written_out() {
    (3..150).for_each(check);
}
