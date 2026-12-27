//! Runs made at random: whatever the chunks, their order, the threads and the
//! memory, the raster is that of a run in one chunk (DM-32, D142).

use std::collections::BTreeMap;

use lasrust_core::{BoundingBox, NODATA, Scaling};
use lasrust_engine::pipeline::Query;
use lasrust_engine::plan::{self, Chunks, Cutting, PlanError, Split};
use lasrust_engine::raster::MIN_MEMORY;

use super::engine::{How, Points, Raster, Source, assert_same, cells_of, merged};

/// Numbers at random, the same for a seed.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }

    pub fn shuffled(&mut self, n: usize) -> Vec<usize> {
        let mut order: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            order.swap(i, self.below(i as u64 + 1) as usize);
        }
        order
    }
}

/// Files of points around a place, which may touch, overlap or lie apart. Their
/// Z is a whole number of quarters, so that no sum is rounded.
fn files(r: &mut Rng, res: f64) -> (Vec<Source>, Vec<plan::Source>) {
    let at = [0, 1].map(|_| r.pick(&[0.0, 1000.0, -1000.0, -12.0, 625_000.0]));
    // Tiles whose edges the cells divide, or not.
    let side = r.pick(&[10.0, 12.5, res * 8.0, res * 7.5]);
    let count = 1 + r.below(5);
    let mut sources = Vec::new();
    let mut declared = Vec::new();
    for file in 0..count {
        let scale = r.pick(&[0.01, 0.001, 0.25, 0.1]);
        let scaling = [0, 1].map(|axis| {
            let offset = r.pick(&[0.0, at[axis], at[axis] + 0.03]);
            Scaling::new(scale, offset).unwrap()
        });
        let tile = [0, 1].map(|axis| at[axis] + side * r.below(3) as f64);
        let stored = |v: f64, axis: usize| scaling[axis].stored(v).unwrap();
        let (mut x, mut y, mut z) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..1 + r.below(60) {
            let [px, py] = tile.map(|from| match r.below(4) {
                // On a cell line, on an edge of the tile, or anywhere.
                0 => from + (r.below(1000) as f64 / 1000.0 * side / res).floor() * res,
                1 => from + side * r.below(2) as f64,
                _ => from + side * r.below(1000) as f64 / 1000.0,
            });
            x.push(stored(px, 0));
            y.push(stored(py, 1));
            z.push(r.below(400) as f64 / 4.0 - 20.0);
        }
        let ends = |v: &[i32], axis: usize| {
            let [low, high] = [v.iter().min().unwrap(), v.iter().max().unwrap()];
            [low, high].map(|v| scaling[axis].coordinate(*v))
        };
        let (mut ex, mut ey) = (ends(&x, 0), ends(&y, 1));
        // The box of the tile, which holds the points, or that of the points.
        if r.below(2) == 0 {
            ex = [ex[0].min(tile[0]), ex[1].max(tile[0] + side)];
            ey = [ey[0].min(tile[1]), ey[1].max(tile[1] + side)];
        }
        declared.push(plan::Source {
            stem: format!("f{file}"),
            bounds: BoundingBox::new(ex[0], ey[0], ex[1], ey[1]).unwrap(),
        });
        sources.push(vec![Points {
            scaling,
            x,
            y,
            values: BTreeMap::from([("Z".into(), z)]),
        }]);
    }
    (sources, declared)
}

fn raster(r: &mut Rng) -> Raster {
    let res = r.pick(&[0.1, 0.2, 0.25, 0.3, 0.5, 0.7, 1.0, 2.0, 3.0, 7.0]);
    match r.below(3) {
        0 => Raster::new(res, res, &["max", "min", "count"]),
        1 => Raster::new(res, res, &["z_mean", "max", "count", "z_sd"]),
        _ => Raster::new(res, res * r.pick(&[1.5, 3.0, 3.7]), &["z_mean", "min"]),
    }
}

/// A way to go, of any order, threads, batches and memory.
fn how(r: &mut Rng, chunks: &Chunks) -> How {
    let limit = r.pick(&[None, None, Some(0), Some(3 * MIN_MEMORY)]);
    How {
        order: r.shuffled(chunks.len()),
        threads: r.pick(&[1, 2, 8]),
        // With the least memory, each batch goes to the disk and back.
        batch: if limit.is_some() {
            0
        } else {
            r.pick(&[0, 1, 7])
        },
        limit,
        independent: false,
        product: r.below(2) == 0,
    }
}

/// Splits chunks along an octree that covers all.
fn split(chunks: &mut Chunks, sources: &[Source], target: u64) {
    let b = chunks.bounds();
    let side = (b.xmax() - b.xmin()).max(b.ymax() - b.ymin()) + 1.3;
    let root = BoundingBox::new(b.xmin(), b.ymin(), b.xmin() + side, b.ymin() + side).unwrap();
    let count = |source: usize, area: &BoundingBox| -> Result<u64, PlanError> {
        let of = |points: &Points| {
            let places = points.x.iter().zip(&points.y);
            let within = places.filter(|&(&x, &y)| {
                let x = points.scaling[0].coordinate(x);
                let y = points.scaling[1].coordinate(y);
                (area.xmin()..=area.xmax()).contains(&x) && (area.ymin()..=area.ymax()).contains(&y)
            });
            within.count() as u64
        };
        Ok(sources[source].iter().map(of).sum())
    };
    let split = Split {
        target,
        max_depth: 4,
    };
    chunks.split(&split, |_| Some(root), count).unwrap();
}

fn check(seeds: std::ops::Range<u64>) {
    let (mut several, mut pieces, mut values) = (0, 0, 0);
    for seed in seeds {
        let mut r = Rng(seed);
        let raster = raster(&mut r);
        let (sources, declared) = files(&mut r, raster.res);
        let whole = |chunk: &Chunks| plan::Source {
            stem: "all".into(),
            bounds: chunk.bounds(),
        };
        let mut expected = None;
        for cut in 0..3 {
            let chunk = r.pick(&[5.0, 10.0, raster.res * 5.0, 3.7]);
            let cutting = Cutting {
                chunk: if cut == 1 { chunk } else { 0.0 },
                buffer: raster.buffer(r.pick(&[0.0, 1.0]), false, false),
                ..Cutting::default()
            };
            let mut chunks = Chunks::new(declared.clone(), &cutting).unwrap();
            if cut == 2 {
                split(&mut chunks, &sources, 1 + r.below(20));
                pieces += chunks.iter().filter(|c| c.piece().is_some()).count();
            }
            several += usize::from(chunks.len() > 1);
            let how = how(&mut r, &chunks);
            let found = merged(&chunks, &sources, &raster, &how);
            let expected = expected.get_or_insert_with(|| {
                let one = Chunks::new(vec![whole(&chunks)], &Cutting::default()).unwrap();
                // Every point of every file, as of one file.
                let mut all = vec![Vec::new()];
                for points in sources.iter().flatten() {
                    all[0].push(Points {
                        scaling: points.scaling,
                        x: points.x.clone(),
                        y: points.y.clone(),
                        values: points.values.clone(),
                    });
                }
                let found = merged(&one, &all, &raster, &How::default());
                if raster.window <= raster.res {
                    counts_every_point(&found, &raster, &all[0]);
                }
                values += cells_of(&found, 0).iter().filter(|&&v| v != NODATA).count();
                found
            });
            assert_same(
                &found,
                expected,
                &format!("seed {seed}, cut {cut}, {raster:?}, {how:?}"),
            );
        }
        queries(&mut r, &raster, &sources, &declared, seed);
    }
    assert!(several > 0 && pieces > 0 && values > 0);
}

/// No point is lost, also none on an outer edge.
fn counts_every_point(found: &dyn lasrust_core::ReadTiles, raster: &Raster, all: &[Points]) {
    if let Some(band) = raster.methods.iter().position(|m| m == "count") {
        let cells = cells_of(found, band);
        let counted: f64 = cells
            .iter()
            .filter(|&&v| v != NODATA)
            .map(|&v| f64::from(v))
            .sum();
        let points: usize = all.iter().map(|points| points.x.len()).sum();
        assert_eq!(counted, points as f64, "{raster:?}");
    }
}

/// Rectangles, whole and split: the same raster, with no value outside them.
fn queries(r: &mut Rng, raster: &Raster, sources: &[Source], declared: &[plan::Source], seed: u64) {
    let catalog = Chunks::new(declared.to_vec(), &Cutting::default()).unwrap();
    let b = catalog.bounds();
    let queries: Vec<Query> = (0..1 + r.below(3))
        .map(|_| {
            let mut along = |low: f64, high: f64| {
                let from = low + (high - low) * (r.below(120) as f64 / 100.0 - 0.2);
                let snap = r.below(2) == 0;
                let ends = [from, from + (high - low) * r.below(80) as f64 / 100.0];
                ends.map(|v| {
                    if snap {
                        (v / raster.res).round() * raster.res
                    } else {
                        v
                    }
                })
            };
            let (x, y) = (along(b.xmin(), b.xmax()), along(b.ymin(), b.ymax()));
            Query::Rectangle(BoundingBox::new(x[0], y[0], x[1], y[1]).unwrap())
        })
        .collect();
    let asked = r.pick(&[0.0, 0.4, 1.0, 2.5]) * raster.res;
    let cutting = Cutting {
        queries: &queries,
        buffer: raster.buffer(asked, true, false),
        ..Cutting::default()
    };
    let whole = Chunks::new(declared.to_vec(), &cutting).unwrap();
    let expected = merged(&whole, sources, raster, &How::default());
    let mut pieces = whole.clone();
    split(&mut pieces, sources, 1 + r.below(10));
    for chunks in [&whole, &pieces] {
        let how = how(r, chunks);
        let found = merged(chunks, sources, raster, &how);
        let what = format!("seed {seed}, {} chunks, {raster:?}, {how:?}", chunks.len());
        assert_same(&found, &expected, &what);
    }
    // The cells that no rectangle touches have no value.
    let grid = *lasrust_core::ReadTiles::grid(&expected);
    let cells = cells_of(&expected, 0);
    for (i, _) in cells.iter().enumerate().filter(|(_, v)| **v != NODATA) {
        let (row, col) = (
            i as u64 / u64::from(grid.ncols()),
            i as u64 % u64::from(grid.ncols()),
        );
        let west = grid.xmin() + col as f64 * grid.resolution();
        let north = grid.ymax() - row as f64 * grid.resolution();
        let near = 1e-5 * grid.resolution();
        let touches = queries.iter().any(|query| {
            let Query::Rectangle(b) = query else {
                unreachable!()
            };
            west <= b.xmax() + near
                && west + grid.resolution() >= b.xmin() - near
                && north >= b.ymin() - near
                && north - grid.resolution() <= b.ymax() + near
        });
        assert!(touches, "seed {seed}: row {row}, column {col}");
    }
}

#[test]
fn rasters_do_not_depend_on_the_chunks() {
    check(0..2);
}

/// More of them. The name is that of the tests that the nightly run takes.
#[test]
#[ignore = "takes minutes without optimizations"]
fn large_fixtures_many_rasters_do_not_depend_on_the_chunks() {
    check(2..150);
}
