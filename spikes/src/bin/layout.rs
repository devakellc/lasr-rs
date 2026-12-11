//! P0-5: costs of the column layout, on the decoded points of a file.
//!
//! ```text
//! layout FILE [--threads N] [--reps R]
//! ```
//!
//! Decodes the file once, untimed, then times on a rayon pool of N threads:
//!
//! - unpacking LAS records of format 6 into DM-2 columns, and of format 7,
//!   made in memory by appending a synthetic RGB to each record;
//! - the highest Z per 1 m cell (DM-28, DM-29) with three layouts: scaled
//!   `i32` columns converted to `f64` on the fly, `f64` columns, and lasR's
//!   packed records read field by field per point; and two more variants on
//!   `i32` columns: Z kept as an integer until the end, and the cell also
//!   computed on the integers (checked against the `f64` cell first);
//! - `Classification == 2` into a bit mask, on a `u8` column and on packed
//!   records.
//!
//! Each measurement runs once untimed, then R times; the variants compared
//! run interleaved, and the ratio of each kernel to the `f64` one is printed
//! per round. The results of the layouts are compared and the program stops
//! if they differ.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasr_spikes::{
    Args, Checksum, ChunkDecoder, Columns, FORMAT6_LEN, FORMAT7_LEN, LASR_CLASSIFICATION, LASR_X,
    LASR_Y, LASR_Z, LASR6_LEN, LazFile, PIECE, lasr_records, measure, measure_interleaved, median,
    pool, report, unpack_parallel,
};
use laz::DecompressionSelection;
use rayon::prelude::*;

/// A north-up grid aligned as lasR aligns it (DM-28).
struct Grid {
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
    res: f64,
    ncols: usize,
    nrows: usize,
}

/// lasR's `floor_snapped` (`Grid.h`).
#[inline(always)]
fn floor_snapped(q: f64) -> i64 {
    let r = q.round();
    if (q - r).abs() < 1e-6 {
        r as i64
    } else {
        q.floor() as i64
    }
}

impl Grid {
    fn aligned(min: [f64; 3], max: [f64; 3], res: f64) -> Self {
        // `round` rounds halves away from zero, as C's `round`.
        let low = |v: f64| ((v - res / 2.0) / res).round() * res;
        let (xmin, ymin) = (low(min[0]), low(min[1]));
        let (xmax, ymax) = (low(max[0]) + res, low(max[1]) + res);
        Self {
            xmin,
            ymin,
            xmax,
            ymax,
            res,
            ncols: ((xmax - xmin) / res).round() as usize,
            nrows: ((ymax - ymin) / res).round() as usize,
        }
    }

    fn cells(&self) -> usize {
        self.ncols * self.nrows
    }

    /// lasR's `Grid::cell_from_xy` (DM-29).
    #[inline(always)]
    fn cell(&self, x: f64, y: f64) -> Option<usize> {
        if x < self.xmin || x > self.xmax || y < self.ymin || y > self.ymax {
            return None;
        }
        let mut col = floor_snapped((x - self.xmin) / self.res);
        let mut row = floor_snapped((self.ymax - y) / self.res);
        if y == self.ymin || row >= self.nrows as i64 {
            row = self.nrows as i64 - 1;
        }
        if x == self.xmax || col >= self.ncols as i64 {
            col = self.ncols as i64 - 1;
        }
        Some(row as usize * self.ncols + col as usize)
    }
}

/// A layout of the coordinates: updates a raster of `Cell` with the points
/// of a range, then makes the `f32` raster of the result.
trait Layout: Sync {
    type Cell: Copy + PartialOrd + Send + Sync;
    const EMPTY: Self::Cell;
    fn max_z(&self, points: Range<usize>, grid: &Grid, raster: &mut [Self::Cell]);
    fn finish(&self, raster: Vec<Self::Cell>) -> Vec<f32>;
}

#[inline(always)]
fn keep_highest<T: PartialOrd>(raster: &mut [T], cell: Option<usize>, z: T) {
    if let Some(cell) = cell
        && z > raster[cell]
    {
        raster[cell] = z;
    }
}

/// Scaled `i32` columns, converted to `f64` on the fly (DM-13).
#[derive(Clone, Copy)]
struct ScaledI32<'a> {
    x: &'a [i32],
    y: &'a [i32],
    z: &'a [i32],
    scale: [f64; 3],
    offset: [f64; 3],
}

impl Layout for ScaledI32<'_> {
    type Cell = f32;
    const EMPTY: f32 = f32::NEG_INFINITY;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [f32]) {
        let (s, o) = (self.scale, self.offset);
        let xs = &self.x[p.clone()];
        let ys = &self.y[p.clone()];
        let zs = &self.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            let x = o[0] + s[0] * f64::from(x);
            let y = o[1] + s[1] * f64::from(y);
            let z = o[2] + s[2] * f64::from(z);
            keep_highest(raster, grid.cell(x, y), z as f32);
        }
    }

    fn finish(&self, raster: Vec<f32>) -> Vec<f32> {
        raster
    }
}

/// Not one of the three layouts asked for: scaled `i32` columns with X and
/// Y converted on the fly, and Z compared as the stored integer and
/// converted once per cell at the end. DM-16 allows it: with a positive
/// scale the conversion is monotonic, so the raster is the same.
struct ScaledI32IntegerZ<'a>(ScaledI32<'a>);

impl Layout for ScaledI32IntegerZ<'_> {
    type Cell = i32;
    const EMPTY: i32 = i32::MIN;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [i32]) {
        let (s, o) = (self.0.scale, self.0.offset);
        let xs = &self.0.x[p.clone()];
        let ys = &self.0.y[p.clone()];
        let zs = &self.0.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            let x = o[0] + s[0] * f64::from(x);
            let y = o[1] + s[1] * f64::from(y);
            keep_highest(raster, grid.cell(x, y), z);
        }
    }

    fn finish(&self, raster: Vec<i32>) -> Vec<f32> {
        z_raster(raster, self.0.scale[2], self.0.offset[2])
    }
}

/// The `f32` raster of a raster of stored Z.
fn z_raster(raster: Vec<i32>, scale: f64, offset: f64) -> Vec<f32> {
    assert!(scale > 0.0);
    raster
        .par_iter()
        .map(|&z| {
            if z == i32::MIN {
                f32::NEG_INFINITY
            } else {
                (offset + scale * f64::from(z)) as f32
            }
        })
        .collect()
}

/// The grid in stored integers, when the cell of DM-29 can be computed on
/// them with the same result (DM-16): the resolution is a whole number `k`
/// of units of the X and Y scale, and the edges of the grid are whole numbers
/// of units from the offsets. Inside the grid, the exact quotient
/// `(x - xmin) / res` is then a whole number or at least `1 / k` from one,
/// far more than the rounding of the `f64` formula and its 1e-6 snap, so
/// `floor` of the integer quotient is the cell that formula gives. On the
/// outer edges the `f64` formula compares coordinates exactly, and a rounded
/// `offset + scale × stored` may fall on either side: there the integer path
/// hands the point to the `f64` formula.
#[derive(Clone, Copy)]
struct IntegerGrid {
    xmin: i32,
    xmax: i32,
    ymin: i32,
    ymax: i32,
    k: u32,
    ncols: usize,
}

impl IntegerGrid {
    fn new(grid: &Grid, scale: [f64; 3], offset: [f64; 3]) -> Option<Self> {
        let whole = |v: f64| {
            let r = v.round();
            ((v - r).abs() < 1e-9 && r.abs() < f64::from(i32::MAX)).then_some(r)
        };
        if scale[0] != scale[1] {
            return None;
        }
        let k = whole(grid.res / scale[0])?;
        if !(1.0..=1e5).contains(&k) {
            return None;
        }
        let unit = |v: f64, axis: usize| whole((v - offset[axis]) / scale[axis]).map(|r| r as i32);
        Some(Self {
            xmin: unit(grid.xmin, 0)?,
            xmax: unit(grid.xmax, 0)?,
            ymin: unit(grid.ymin, 1)?,
            ymax: unit(grid.ymax, 1)?,
            k: k as u32,
            ncols: grid.ncols,
        })
    }

    /// The cell of a point strictly inside the grid; `None` for a point on or
    /// beyond an outer edge. A point on a vertical cell line gets the column
    /// east of it, on a horizontal line the row south of it (DM-29).
    #[inline(always)]
    fn inner_cell(&self, x: i32, y: i32) -> Option<usize> {
        if x <= self.xmin || x >= self.xmax || y <= self.ymin || y >= self.ymax {
            return None;
        }
        let col = x.wrapping_sub(self.xmin) as u32 / self.k;
        let row = self.ymax.wrapping_sub(y) as u32 / self.k;
        Some(row as usize * self.ncols + col as usize)
    }

    /// The cell of any point: the integer path inside, the `f64` formula on
    /// and beyond the outer edges.
    #[inline(always)]
    fn cell(&self, x: i32, y: i32, grid: &Grid, s: [f64; 3], o: [f64; 3]) -> Option<usize> {
        match self.inner_cell(x, y) {
            Some(cell) => Some(cell),
            None => edge_cell(x, y, grid, s, o),
        }
    }
}

#[cold]
#[inline(never)]
fn edge_cell(x: i32, y: i32, grid: &Grid, s: [f64; 3], o: [f64; 3]) -> Option<usize> {
    grid.cell(o[0] + s[0] * f64::from(x), o[1] + s[1] * f64::from(y))
}

/// Not one of the three layouts asked for: scaled `i32` columns with the
/// cell computed on the stored integers ([`IntegerGrid`]) and Z compared as
/// the stored integer, converted once per cell at the end: no conversion to
/// `f64` per point.
struct IntegerCell<'a> {
    columns: ScaledI32<'a>,
    grid: IntegerGrid,
}

impl Layout for IntegerCell<'_> {
    type Cell = i32;
    const EMPTY: i32 = i32::MIN;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [i32]) {
        let (s, o) = (self.columns.scale, self.columns.offset);
        let xs = &self.columns.x[p.clone()];
        let ys = &self.columns.y[p.clone()];
        let zs = &self.columns.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            keep_highest(raster, self.grid.cell(x, y, grid, s, o), z);
        }
    }

    fn finish(&self, raster: Vec<i32>) -> Vec<f32> {
        z_raster(raster, self.columns.scale[2], self.columns.offset[2])
    }
}

/// Checks that the integer path gives the cell of the `f64` formula for
/// every point of `columns` and for points on and next to every kind of
/// line, and that a point on a cell line goes east or south (DM-29).
fn check_integer_cells(columns: &ScaledI32<'_>, grid: &Grid, ig: &IntegerGrid) {
    let (s, o) = (columns.scale, columns.offset);
    let float_cell =
        |x: i32, y: i32| grid.cell(o[0] + s[0] * f64::from(x), o[1] + s[1] * f64::from(y));
    let k = ig.k as i32;
    let (mut vertical, mut horizontal, mut edge) = (0u64, 0u64, 0u64);
    for ((&x, &y), _) in columns.x.iter().zip(columns.y).zip(columns.z) {
        assert_eq!(ig.cell(x, y, grid, s, o), float_cell(x, y), "point {x} {y}");
        match ig.inner_cell(x, y) {
            None => edge += 1,
            Some(_) => {
                vertical += u64::from((x - ig.xmin) % k == 0);
                horizontal += u64::from((ig.ymax - y) % k == 0);
            }
        }
    }
    println!(
        "CELLS points={} on_vertical_lines={vertical} on_horizontal_lines={horizontal} \
         on_outer_edges={edge}: integer and f64 cells equal",
        columns.x.len()
    );

    // Coordinates on, just before and just after the outer edges, every
    // inner line near them and lines in the middle, and every pair of them.
    let near = |low: i32, high: i32, cells: i32, from_low: bool| {
        let mut v = Vec::new();
        for m in [0, 1, 2, cells / 2, cells - 1, cells] {
            let line = if from_low { low + m * k } else { high - m * k };
            v.extend([line - 1, line, line + 1]);
        }
        v
    };
    let (ncols, nrows) = (grid.ncols as i32, grid.nrows as i32);
    let xs = near(ig.xmin, ig.xmax, ncols, true);
    let ys = near(ig.ymin, ig.ymax, nrows, false);
    for &x in &xs {
        for &y in &ys {
            assert_eq!(ig.cell(x, y, grid, s, o), float_cell(x, y), "point {x} {y}");
        }
    }
    // Lines: east and south of them; outer east and south edges: last
    // column and row; beyond the edges: outside.
    let (ymid, xmid) = (
        ig.ymax - k / 2 - k * (nrows / 2),
        ig.xmin + k / 2 + k * (ncols / 2),
    );
    let col_of = |x: i32| ig.cell(x, ymid, grid, s, o).map(|c| c % grid.ncols);
    let row_of = |y: i32| ig.cell(xmid, y, grid, s, o).map(|c| c / grid.ncols);
    for m in 1..ncols {
        assert_eq!(col_of(ig.xmin + m * k), Some(m as usize));
    }
    for m in 1..nrows {
        assert_eq!(row_of(ig.ymax - m * k), Some(m as usize));
    }
    assert_eq!(col_of(ig.xmin), Some(0));
    assert_eq!(col_of(ig.xmax), Some(grid.ncols - 1));
    assert_eq!(row_of(ig.ymax), Some(0));
    assert_eq!(row_of(ig.ymin), Some(grid.nrows - 1));
    assert_eq!(col_of(ig.xmin - 1), None);
    assert_eq!(col_of(ig.xmax + 1), None);
    assert_eq!(row_of(ig.ymax + 1), None);
    assert_eq!(row_of(ig.ymin - 1), None);
    println!(
        "CELLS synthetic={}: integer and f64 cells equal; points on cell lines go east and south",
        xs.len() * ys.len() + (ncols + nrows) as usize + 8
    );
}

/// `f64` columns.
struct Float64<'a> {
    x: &'a [f64],
    y: &'a [f64],
    z: &'a [f64],
}

impl Layout for Float64<'_> {
    type Cell = f32;
    const EMPTY: f32 = f32::NEG_INFINITY;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [f32]) {
        let xs = &self.x[p.clone()];
        let ys = &self.y[p.clone()];
        let zs = &self.z[p];
        for ((&x, &y), &z) in xs.iter().zip(ys).zip(zs) {
            keep_highest(raster, grid.cell(x, y), z as f32);
        }
    }

    fn finish(&self, raster: Vec<f32>) -> Vec<f32> {
        raster
    }
}

/// lasR's packed records, the fields read one by one per point.
struct Packed<'a> {
    records: &'a [[u8; LASR6_LEN]],
    scale: [f64; 3],
    offset: [f64; 3],
}

#[inline(always)]
fn i32_at(r: &[u8; LASR6_LEN], o: usize) -> i32 {
    i32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]])
}

impl Layout for Packed<'_> {
    type Cell = f32;
    const EMPTY: f32 = f32::NEG_INFINITY;

    fn max_z(&self, p: Range<usize>, grid: &Grid, raster: &mut [f32]) {
        let (s, o) = (self.scale, self.offset);
        for r in &self.records[p] {
            let x = o[0] + s[0] * f64::from(i32_at(r, LASR_X));
            let y = o[1] + s[1] * f64::from(i32_at(r, LASR_Y));
            let z = o[2] + s[2] * f64::from(i32_at(r, LASR_Z));
            keep_highest(raster, grid.cell(x, y), z as f32);
        }
    }

    fn finish(&self, raster: Vec<f32>) -> Vec<f32> {
        raster
    }
}

/// The highest Z per cell, on the current pool. Each thread takes pieces of
/// `PIECE` points from a shared counter into its own raster; the rasters are
/// then merged in parallel, cell range by cell range.
fn max_z<L: Layout>(layout: &L, n: usize, grid: &Grid) -> Vec<f32> {
    let pieces = n.div_ceil(PIECE);
    let next = AtomicUsize::new(0);
    let mut rasters = rayon::broadcast(|_| {
        let mut raster = vec![L::EMPTY; grid.cells()];
        loop {
            let piece = next.fetch_add(1, Ordering::Relaxed);
            if piece >= pieces {
                break;
            }
            let start = piece * PIECE;
            layout.max_z(start..n.min(start + PIECE), grid, &mut raster);
        }
        raster
    });
    let mut out = rasters.swap_remove(0);
    merge(&mut out, &rasters);
    layout.finish(out)
}

/// Merges `others` into `out`, cell range by cell range, in parallel.
fn merge<T: Copy + PartialOrd + Send + Sync>(out: &mut [T], others: &[Vec<T>]) {
    out.par_chunks_mut(PIECE)
        .enumerate()
        .for_each(|(k, cells)| {
            for other in others {
                for (a, &b) in cells.iter_mut().zip(&other[k * PIECE..]) {
                    if b > *a {
                        *a = b;
                    }
                }
            }
        });
}

/// One bit per point: `class[i] == value`.
fn mask_u8(class: &[u8], value: u8, mask: &mut [u64]) {
    mask.par_chunks_mut(PIECE / 64)
        .zip(class.par_chunks(PIECE))
        .for_each(|(words, class)| {
            for (word, class) in words.iter_mut().zip(class.chunks(64)) {
                let mut bits = 0u64;
                for (i, &c) in class.iter().enumerate() {
                    bits |= u64::from(c == value) << i;
                }
                *word = bits;
            }
        });
}

/// The same on lasR's packed records.
fn mask_packed(records: &[[u8; LASR6_LEN]], value: u8, mask: &mut [u64]) {
    mask.par_chunks_mut(PIECE / 64)
        .zip(records.par_chunks(PIECE))
        .for_each(|(words, records)| {
            for (word, records) in words.iter_mut().zip(records.chunks(64)) {
                let mut bits = 0u64;
                for (i, r) in records.iter().enumerate() {
                    bits |= u64::from(r[LASR_CLASSIFICATION] == value) << i;
                }
                *word = bits;
            }
        });
}

/// FNV-1a of the bits of a raster, to compare runs.
fn digest(raster: &[f32]) -> u64 {
    raster.iter().fold(0xcbf2_9ce4_8422_2325, |h, v| {
        (h ^ u64::from(v.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Format 7 records: each format 6 record followed by a synthetic RGB.
fn with_rgb(records: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(records.len() / FORMAT6_LEN * FORMAT7_LEN);
    for (i, r) in records.as_chunks::<FORMAT6_LEN>().0.iter().enumerate() {
        out.extend_from_slice(r);
        for c in rgb_of(i) {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    out
}

fn rgb_of(i: usize) -> [u16; 3] {
    [i as u16, (i * 3) as u16, (i * 7) as u16]
}

fn main() {
    let args = Args::parse();
    let [path] = &args.positional[..] else {
        eprintln!("usage: layout FILE [--threads N] [--reps R]");
        std::process::exit(2);
    };
    let threads = args.number("threads", 1);
    let reps = args.number("reps", 5);
    let file = LazFile::open(path).unwrap_or_else(|e| panic!("{e}"));
    let n = file.points;
    let pool = pool(threads);

    let mut records = vec![0u8; n * FORMAT6_LEN];
    pool.install(|| {
        file.decode_parallel(
            ChunkDecoder::OneChunkTable,
            DecompressionSelection::all(),
            &mut records,
        )
    });
    let checksum = Checksum::of_records(&records, FORMAT6_LEN);
    println!("CHECKSUM layout {checksum}");

    // Unpacking, into columns allocated and written once before timing.
    let mut cols = Columns::zeroed(n, false);
    let t = measure(reps, || {
        pool.install(|| unpack_parallel(&records, false, cols.as_mut()));
    });
    report("unpack-format6", threads, n, &t);
    assert_eq!(Checksum::of_columns(&cols), checksum);

    let records7 = with_rgb(&records);
    drop(records);
    let mut cols7 = Columns::zeroed(n, true);
    let t = measure(reps, || {
        pool.install(|| unpack_parallel(&records7, true, cols7.as_mut()));
    });
    report("unpack-format7", threads, n, &t);
    assert_eq!(Checksum::of_columns(&cols7), checksum);
    for i in 0..n {
        assert_eq!([cols7.red[i], cols7.green[i], cols7.blue[i]], rgb_of(i));
    }
    drop(records7);
    drop(cols7);

    // The three layouts of the coordinates.
    let (scale, offset) = (file.scale, file.offset);
    let to_f64 = |v: &[i32], a: usize| -> Vec<f64> {
        v.iter()
            .map(|&s| offset[a] + scale[a] * f64::from(s))
            .collect()
    };
    let (x64, y64, z64) = (to_f64(&cols.x, 0), to_f64(&cols.y, 1), to_f64(&cols.z, 2));
    let packed = lasr_records(&cols);
    let (packed, _) = packed.as_chunks::<LASR6_LEN>();
    let grid = Grid::aligned(file.min, file.max, 1.0);
    println!(
        "GRID xmin={} ymin={} xmax={} ymax={} ncols={} nrows={}",
        grid.xmin, grid.ymin, grid.xmax, grid.ymax, grid.ncols, grid.nrows
    );

    let i32_layout = ScaledI32 {
        x: &cols.x,
        y: &cols.y,
        z: &cols.z,
        scale,
        offset,
    };
    let f64_layout = Float64 {
        x: &x64,
        y: &y64,
        z: &z64,
    };
    let packed_layout = Packed {
        records: packed,
        scale,
        offset,
    };

    // The kernels run interleaved, so that a change of load hits them all.
    let integer_grid =
        IntegerGrid::new(&grid, scale, offset).expect("the cells cannot be computed on integers");
    check_integer_cells(&i32_layout, &grid, &integer_grid);
    let integer_cell = IntegerCell {
        columns: i32_layout,
        grid: integer_grid,
    };
    let names = [
        "maxz-i32",
        "maxz-f64",
        "maxz-packed",
        "maxz-i32-integer-z",
        "maxz-integer-cell",
    ];
    let kernels: [&(dyn Fn() -> Vec<f32> + Sync); 5] = [
        &|| max_z(&i32_layout, n, &grid),
        &|| max_z(&f64_layout, n, &grid),
        &|| max_z(&packed_layout, n, &grid),
        &|| max_z(&ScaledI32IntegerZ(i32_layout), n, &grid),
        &|| max_z(&integer_cell, n, &grid),
    ];
    let rasters: Vec<RefCell<Vec<f32>>> = kernels.iter().map(|_| RefCell::default()).collect();
    let mut runs: Vec<Box<dyn FnMut() + '_>> = kernels
        .iter()
        .zip(&rasters)
        .map(|(&kernel, raster)| {
            let pool = &pool;
            Box::new(move || *raster.borrow_mut() = pool.install(kernel)) as Box<dyn FnMut()>
        })
        .collect();
    let mut fs: Vec<&mut dyn FnMut()> = runs.iter_mut().map(|f| f.as_mut() as _).collect();
    let timings = measure_interleaved(1, reps, &mut fs);
    for (name, t) in names.iter().zip(&timings) {
        report(name, threads, n, t);
    }
    // The time of each kernel over the time of the f64 one in the same round.
    for k in [0, 2, 3, 4] {
        let ratios: Vec<f64> = (timings[k].wall.iter())
            .zip(&timings[1].wall)
            .map(|(a, b)| a / b)
            .collect();
        let (low, high) = ratios
            .iter()
            .fold((f64::INFINITY, 0f64), |(l, h), &r| (l.min(r), h.max(r)));
        println!(
            "RATIO {}/maxz-f64 threads={threads} median={:.3} min={low:.3} max={high:.3}",
            names[k],
            median(&ratios)
        );
    }
    drop(runs);
    let rasters: Vec<Vec<f32>> = rasters.into_iter().map(RefCell::into_inner).collect();
    assert!(
        rasters.iter().all(|r| r == &rasters[0]),
        "the layouts give different rasters"
    );
    let filled = rasters[0].iter().filter(|v| v.is_finite()).count();
    let highest = rasters[0].iter().copied().fold(f32::NEG_INFINITY, f32::max);
    println!(
        "RASTER cells={} filled={filled} highest={highest} digest={:016x}",
        grid.cells(),
        digest(&rasters[0])
    );

    // The merge alone, for its share of the kernel time.
    let others = vec![rasters[0].clone(); threads - 1];
    let mut merged = rasters[0].clone();
    let t = measure(reps, || pool.install(|| merge(&mut merged, &others)));
    assert!(merged == rasters[0]);
    report("maxz-merge", threads, grid.cells(), &t);
    drop(others);

    // The condition, on a u8 column and on packed records.
    let mut mask_a = vec![0u64; n.div_ceil(64)];
    let mut mask_b = vec![0u64; n.div_ceil(64)];
    let timings = measure_interleaved(
        1,
        reps,
        &mut [
            &mut || pool.install(|| mask_u8(&cols.classification, 2, &mut mask_a)),
            &mut || pool.install(|| mask_packed(packed, 2, &mut mask_b)),
        ],
    );
    report("mask-u8", threads, n, &timings[0]);
    report("mask-packed", threads, n, &timings[1]);
    assert!(mask_a == mask_b);
    let ones_u8: u64 = mask_a.iter().map(|w| u64::from(w.count_ones())).sum();
    let ones_packed: u64 = mask_b.iter().map(|w| u64::from(w.count_ones())).sum();
    assert_eq!(ones_u8, checksum.classes[2]);
    assert_eq!(ones_packed, checksum.classes[2]);
    println!("MASK ones={ones_u8}");

    // Bytes per point: all attributes, then X, Y, Z and classification.
    let f64_extra = 12;
    for (layout, all6, all7, xyzc) in [
        ("columns-i32", 32, 38, 13),
        (
            "columns-f64",
            32 + f64_extra,
            38 + f64_extra,
            13 + f64_extra,
        ),
        ("lasr-packed", LASR6_LEN, LASR6_LEN + 6, LASR6_LEN),
        ("las-records", FORMAT6_LEN, FORMAT7_LEN, FORMAT6_LEN),
    ] {
        println!("BYTES {layout} format6={all6} format7={all7} xyz_class={xyzc}");
    }
    assert_eq!(cols.bytes_per_point(), 32);
}
