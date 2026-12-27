//! `focal` and `pit_fill` against plain implementations, lasR's own results
//! (`tests/golden/raster_filters`, made by `tools/reference/run.sh filters`)
//! and themselves: a raster cut in parts, and other numbers of threads.

use std::fmt::Write as _;
use std::path::Path;

use lasrust_algo::cells::Cells;
use lasrust_algo::focal::{Function, Window, focal};
use lasrust_algo::pit_fill::{Parameters, pit_fill};
use lasrust_core::raster::NODATA;
use lasrust_core::{BoundingBox, Grid, Raster};

const FUNCTIONS: [Function; 5] = [
    Function::Mean,
    Function::Median,
    Function::Sum,
    Function::Min,
    Function::Max,
];

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// A raster of its own.
#[derive(Clone)]
struct Made {
    cells: Vec<f32>,
    ncols: usize,
    nrows: usize,
}

impl Made {
    fn view(&self) -> Cells<'_> {
        Cells::new(&self.cells, self.ncols, self.nrows, NODATA).unwrap()
    }

    /// Heights with cells and blocks without data, in proportions that differ.
    fn random(random: &mut Random, ncols: usize, nrows: usize) -> Self {
        let empty = [0.0, 0.02, 0.3, 0.9][random.below(4)];
        let base = [0.0, 312.7, -40.0][random.below(3)];
        let rough = [0.0, 0.3, 30.0][random.below(3)];
        let mut cells: Vec<f32> = (0..ncols * nrows)
            .map(|_| {
                if random.unit() < empty {
                    NODATA
                } else {
                    base + rough * random.unit()
                }
            })
            .collect();
        if random.below(2) == 0 && ncols > 0 && nrows > 0 {
            let (col, row) = (random.below(ncols), random.below(nrows));
            for r in row..(row + 9).min(nrows) {
                for c in col..(col + 9).min(ncols) {
                    cells[r * ncols + c] = NODATA;
                }
            }
        }
        Self {
            cells,
            ncols,
            nrows,
        }
    }

    /// The part from a row and a column, of a size.
    fn part(&self, (row, col): (usize, usize), (nrows, ncols): (usize, usize)) -> Self {
        let cells = (row..row + nrows)
            .flat_map(|r| &self.cells[r * self.ncols + col..][..ncols])
            .copied()
            .collect();
        Self {
            cells,
            ncols,
            nrows,
        }
    }
}

fn bits(cells: &[f32]) -> Vec<u32> {
    cells.iter().map(|v| v.to_bits()).collect()
}

fn assert_same(found: &[f32], expected: &[f32], ncols: usize, what: &str) {
    assert_eq!(found.len(), expected.len(), "{what}");
    let mut text = String::new();
    let mut count = 0;
    for (i, (f, e)) in found.iter().zip(expected).enumerate() {
        if f.to_bits() != e.to_bits() {
            count += 1;
            if count <= 5 {
                let _ = write!(text, " ({}, {}): {f:?} for {e:?};", i / ncols, i % ncols);
            }
        }
    }
    assert_eq!(count, 0, "{what}: cells that differ:{text}");
}

/// The window of ST-21 as lasR decides it: `Raster::focal`, whose cells are
/// asked one by one, without the rule of V295.
fn plain_focal(raster: &Made, size: f64, res: f64, function: Function, nodata: f32) -> Vec<f32> {
    let size = size as f32;
    let square_radius = (f64::from(size) / 2.0).powi(2) as f32;
    let mut out = Vec::new();
    for row in 0..raster.nrows {
        for col in 0..raster.ncols {
            let mut values = Vec::new();
            for r in 0..raster.nrows {
                for c in 0..raster.ncols {
                    let v = raster.cells[r * raster.ncols + c];
                    let y = (r as f64 - row as f64) * res;
                    let x = (c as f64 - col as f64) * res;
                    let inside =
                        (r, c) == (row, col) || (y.powi(2) + x.powi(2)) as f32 <= square_radius;
                    if inside && v != nodata && !v.is_nan() {
                        values.push(v);
                    }
                }
            }
            if values.is_empty() {
                out.push(nodata);
                continue;
            }
            let n = values.len();
            let sum = values.iter().fold(0.0f32, |sum, v| sum + v);
            let mut sorted = values.clone();
            sorted.sort_by(f32::total_cmp);
            let result = match function {
                Function::Mean => sum / n as f32,
                Function::Sum => sum,
                Function::Median if n % 2 == 1 => sorted[n / 2],
                Function::Median => (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0,
                // The first of equal ones, as std::min_element.
                Function::Min => values
                    .iter()
                    .fold(values[0], |a, &b| if b < a { b } else { a }),
                Function::Max => values
                    .iter()
                    .fold(values[0], |a, &b| if a < b { b } else { a }),
            };
            out.push(if result.is_nan() { nodata } else { result });
        }
    }
    out
}

/// Which results of `chm_prep` are no data.
#[derive(Clone, Copy, PartialEq)]
enum Rule {
    /// Those below the lowest height of the raster, no data being −99,999 in
    /// every step (lasR).
    Lowest,
    /// Those made from a cell without data (ST-22).
    Source,
}

/// `chm_prep`, line by line, with its loops over single cells. A window that
/// leaves the raster, which the C code reads beyond its end, is left out.
fn plain_pit_fill(raster: &Made, p: (u32, f32, f32, u32, u32), rule: Rule) -> Vec<f32> {
    let (lap, thr_lap, thr_spk, med, dil) = p;
    let (lap, med, dil) = (lap as i64, med as i64, dil as i64);
    let (nl, nc) = (raster.nrows as i64, raster.ncols as i64);
    let at = |i: i64, j: i64| (i * nc + j) as usize;
    let missing = |v: f32| v == NODATA || !v.is_finite();
    let minz = raster
        .cells
        .iter()
        .filter(|&&v| !missing(v))
        .fold(f32::MAX, |a, &b| a.min(b));
    let image: Vec<f32> = raster
        .cells
        .iter()
        .map(|&v| if missing(v) { -99_999.0 } else { v })
        .collect();
    let n = image.len();
    let inside = |i: i64, j: i64, size: i64| {
        let half = (size - 1) / 2;
        let end = size - 1 - half;
        i > half && i < nl - half && j > half && j < nc - half && i + end < nl && j + end < nc
    };

    // prepare_filter_elements
    let centre = (lap - 1) / 2;
    let distance =
        |i: i64, j: i64| (((i - centre).pow(2) + (j - centre).pow(2)) as f64).sqrt() as f32;
    let in_disc = |i: i64, j: i64| f64::from(distance(i, j)) <= (lap - 1) as f64 / 2.0;
    let (mut sum, mut count) = (0.0f32, 0);
    for i in 0..lap {
        for j in 0..lap {
            if in_disc(i, j) {
                sum += distance(i, j);
                count += 1;
            }
        }
    }
    let fe_centre = -sum / count as f32;

    // find_holes
    let (mut map, mut map2) = (vec![false; n], vec![false; n]);
    for i in 0..nl - 1 {
        for j in 0..nc - 1 {
            let mut score = 0.0f32;
            if inside(i, j, lap) {
                for fi in 0..lap {
                    for fj in 0..lap {
                        let fe = if in_disc(fi, fj) {
                            fe_centre + distance(fi, fj)
                        } else {
                            0.0
                        };
                        score +=
                            fe * (image[at(i - centre + fi, j - centre + fj)] / (lap * lap) as f32);
                    }
                }
            }
            map[at(i, j)] = score > thr_lap || score < thr_spk;
        }
    }
    for i in 0..nl - 1 {
        for j in 0..nc - 1 {
            map2[at(i, j)] |= map[at(i, j)];
            if i >= dil && i < nl - dil && j >= dil && j < nc - dil {
                for bi in -dil..=dil {
                    for bj in -dil..=dil {
                        if bi * bi + bj * bj <= dil * dil && map[at(i + bi, j + bj)] {
                            map2[at(i, j)] = true;
                        }
                    }
                }
            }
        }
    }

    // interpolate; `bad` are the results made from a cell without data.
    let mut gi = image.clone();
    let mut bad: Vec<bool> = raster.cells.iter().map(|&v| missing(v)).collect();
    for i in 0..nl - 1 {
        for j in 0..nc - 1 {
            if !map2[at(i, j)] {
                continue;
            }
            let (mut value, mut weight) = (0.0f32, 0.0f32);
            let mut tainted = false;
            for (di, dj) in [(0, -1i64), (0, 1), (-1i64, 0), (1, 0)] {
                for step in 1..=20 {
                    let (mut sum, mut n) = (0.0f32, 0);
                    for side in -step..=step {
                        let r = i + di * step + dj.abs() * side;
                        let c = j + dj * step + di.abs() * side;
                        if (0..nl).contains(&r) && (0..nc).contains(&c) && !map2[at(r, c)] {
                            sum += image[at(r, c)];
                            tainted |= missing(raster.cells[at(r, c)]);
                            n += 1;
                        }
                    }
                    if n > 0 {
                        let part = sum / n as f32 / step as f32;
                        value = if weight > 0.0 { value + part } else { part };
                        weight = (f64::from(weight) + 1.0 / f64::from(step as f32)) as f32;
                        break;
                    }
                }
            }
            if weight > 0.0 {
                gi[at(i, j)] = value / weight;
                bad[at(i, j)] = tainted;
            }
        }
    }
    if rule == Rule::Source {
        for (v, &bad) in gi.iter_mut().zip(&bad) {
            if bad || !v.is_finite() {
                *v = f32::NEG_INFINITY;
            }
        }
    }

    // median_filter
    let mut out = gi.clone();
    for i in 0..nl - 1 {
        for j in 0..nc - 1 {
            if map2[at(i, j)] && inside(i, j, med) {
                let half = (med - 1) / 2;
                let mut window = Vec::new();
                for fi in 0..med {
                    for fj in 0..med {
                        window.push(gi[at(i - half + fi, j - half + fj)]);
                    }
                }
                window.sort_by(f32::total_cmp);
                let middle = ((med * med) as f32 / 2.0).round() as usize - 1;
                out[at(i, j)] = window[middle];
            }
        }
    }
    for v in &mut out {
        let none = match rule {
            Rule::Lowest => *v < minz,
            Rule::Source => *v == f32::NEG_INFINITY,
        };
        if none {
            *v = NODATA;
        }
    }
    out
}

fn parameters(p: (u32, f32, f32, u32, u32)) -> Parameters {
    Parameters::new(p.0, p.1, p.2, p.3, p.4).unwrap()
}

fn random_parameters(random: &mut Random) -> (u32, f32, f32, u32, u32) {
    let thresholds = [
        (0.1, -0.1),
        (0.5, -2.0),
        (-1.0, -2.0),
        (0.02, 0.01),
        (0.0, 0.0),
        (1000.0, -1000.0),
    ][random.below(6)];
    (
        1 + random.below(7) as u32,
        thresholds.0,
        thresholds.1,
        1 + random.below(6) as u32,
        random.below(4) as u32,
    )
}

#[test]
fn the_window_is_every_cell_within_half_its_size() {
    // Size, resolution, reach, cells of the window.
    for (size, res, reach, count) in [
        (0.0, 1.0, 0, 1),
        (0.5, 1.0, 0, 1),
        (1.99, 1.0, 0, 1),
        (2.0, 1.0, 1, 5),
        (3.0, 1.0, 1, 9),
        (4.0, 1.0, 2, 13),
        (5.0, 1.0, 2, 21),
        (10.0, 1.0, 5, 81),
        // lasR shrinks these to one cell (V295).
        (0.3, 0.1, 1, 9),
        (0.44, 0.1, 2, 13),
        (0.6, 0.25, 1, 5),
        // The fourth and third cell of 0.1, together 0.5, are farther in `f64`.
        (1.0, 0.1, 5, 81),
        // Seven cells of 0.1 are 0.7, but not in `f32` (OQ-266).
        (1.4, 0.1, 6, 145),
        (1.5, 0.1, 7, 177),
        (1e30, 1.0, u32::MAX, 0),
        (f64::MAX, f64::MIN_POSITIVE, u32::MAX, 0),
    ] {
        let window = Window::new(size, res).unwrap();
        assert_eq!(window.reach(), reach, "{size} over {res}");
        if count > 0 {
            let one = Made {
                cells: vec![1.0; 21 * 21],
                ncols: 21,
                nrows: 21,
            };
            let sums = focal(&one.view(), &window, Function::Sum);
            assert_eq!(sums[10 * 21 + 10], count as f32, "{size} over {res}");
        }
    }
    for (size, res) in [
        (-1.0, 1.0),
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (1.0, 0.0),
        (1.0, -1.0),
        (1.0, f64::NAN),
        (1.0, f64::INFINITY),
    ] {
        assert!(Window::new(size, res).is_err(), "{size} over {res}");
    }
}

#[test]
fn focal_is_the_plain_one() {
    let mut random = Random(7);
    for round in 0..40 {
        let (ncols, nrows) = (1 + random.below(18), 1 + random.below(18));
        let mut raster = Made::random(&mut random, ncols, nrows);
        if round % 4 == 0 {
            // What no metric gives and a file can hold.
            let odd = [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                0.0,
                -0.0,
                f32::MAX,
                f32::MIN,
                f32::from_bits(1),
            ];
            for v in &mut raster.cells {
                if random.below(3) == 0 {
                    *v = odd[random.below(odd.len())];
                }
            }
        }
        let res = [0.1, 0.25, 0.5, 1.0, 7.0][random.below(5)];
        let size = res * f64::from(random.unit()) * [3.0, 12.0, 60.0][random.below(3)];
        let window = Window::new(size, res).unwrap();
        for function in FUNCTIONS {
            for nodata in [NODATA, f32::NAN] {
                let cells = Cells::new(&raster.cells, ncols, nrows, nodata).unwrap();
                assert_same(
                    &focal(&cells, &window, function),
                    &plain_focal(&raster, size, res, function, nodata),
                    ncols,
                    &format!("round {round}, {function:?}, size {size} over {res}"),
                );
            }
        }
    }
}

#[test]
fn focal_of_a_wide_raster_is_that_of_its_parts() {
    // Wider than what is worked on at a time.
    let mut random = Random(3);
    let cells: Vec<f32> = (0..5000 * 5)
        .map(|_| match random.below(10) {
            0 => NODATA,
            _ => 30.0 * random.unit(),
        })
        .collect();
    let mut heights = bits(&cells);
    heights.sort_unstable();
    heights.dedup();
    assert!(heights.len() > 20_000, "the cells vary");
    let raster = Made {
        cells,
        ncols: 5000,
        nrows: 5,
    };
    let window = Window::new(9.0, 1.0).unwrap();
    for function in FUNCTIONS {
        let whole = focal(&raster.view(), &window, function);
        for start in [1990, 4040] {
            let part = raster.part((0, start), (5, 120));
            let found = focal(&part.view(), &window, function);
            for row in 0..5 {
                assert_eq!(
                    bits(&whole[row * 5000 + start + 4..][..112]),
                    bits(&found[row * 120 + 4..][..112]),
                    "{function:?}"
                );
            }
        }
    }
}

#[test]
fn pit_fill_is_the_plain_one() {
    let mut random = Random(11);
    for round in 0..120 {
        let (ncols, nrows) = (1 + random.below(32), 1 + random.below(32));
        let mut raster = Made::random(&mut random, ncols, nrows);
        if round % 5 == 0 {
            let odd = [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
                f32::MIN,
            ];
            for v in &mut raster.cells {
                if random.below(20) == 0 {
                    *v = odd[random.below(odd.len())];
                }
            }
        }
        let p = random_parameters(&mut random);
        let mut expected = plain_pit_fill(&raster, p, Rule::Source);
        // The same with another no-data value.
        let nodata = [NODATA, -32_768.0, f32::NAN][round % 3];
        for v in raster.cells.iter_mut().chain(&mut expected) {
            if *v == NODATA {
                *v = nodata;
            }
        }
        let cells = Cells::new(&raster.cells, ncols, nrows, nodata).unwrap();
        assert_same(
            &pit_fill(&cells, &parameters(p)),
            &expected,
            ncols,
            &format!("round {round}, {p:?}"),
        );
    }
}

/// Compares the middle of a raster with that of a part which has `margin`
/// cells more on each side, or as many as the raster has.
fn same_in_part(
    raster: &Made,
    random: &mut Random,
    margin: usize,
    filter: impl Fn(&Cells<'_>) -> Vec<f32>,
    whole: &[f32],
) -> bool {
    let pick = |random: &mut Random, n: usize| {
        let from = random.below(n);
        (from, (from + 1 + random.below(12)).min(n))
    };
    let (top, bottom) = pick(random, raster.nrows);
    let (left, right) = pick(random, raster.ncols);
    let first = (top.saturating_sub(margin), left.saturating_sub(margin));
    let last = (
        (bottom + margin).min(raster.nrows),
        (right + margin).min(raster.ncols),
    );
    let part = raster.part(first, (last.0 - first.0, last.1 - first.1));
    let found = filter(&part.view());
    (top..bottom).all(|row| {
        let a = &whole[row * raster.ncols + left..][..right - left];
        let b = &found[(row - first.0) * part.ncols + left - first.1..][..right - left];
        bits(a) == bits(b)
    })
}

#[test]
fn a_part_with_the_reach_around_it_gives_the_cells_of_the_whole() {
    let mut random = Random(5);
    // How often a cell less than the reach was too little: that it is ever so
    // shows that the reach is not too large.
    let mut short = 0;
    for round in 0..10 {
        let (ncols, nrows) = (24 + random.below(36), 24 + random.below(36));
        let raster = Made::random(&mut random, ncols, nrows);

        let window = Window::new(f64::from(random.unit()) * 14.0, 0.7).unwrap();
        let function = FUNCTIONS[round % 5];
        let filter = |cells: &Cells<'_>| focal(cells, &window, function);
        let whole = filter(&raster.view());
        let reach = window.reach() as usize;
        for _ in 0..3 {
            assert!(
                same_in_part(&raster, &mut random, reach, filter, &whole),
                "round {round}: {window:?}, {function:?}"
            );
            if reach > 0 && !same_in_part(&raster, &mut random, reach - 1, filter, &whole) {
                short += 1;
            }
        }

        let p = parameters(random_parameters(&mut random));
        let filter = |cells: &Cells<'_>| pit_fill(cells, &p);
        let whole = filter(&raster.view());
        let reach = p.reach() as usize;
        for _ in 0..3 {
            assert!(
                same_in_part(&raster, &mut random, reach, filter, &whole),
                "round {round}: {p:?}"
            );
        }
    }
    assert!(short > 0);
}

#[test]
fn the_reach_of_deep_holes_is_no_larger_than_needed() {
    let mut random = Random(6);
    // Holes that are deeper than the search, and a margin a cell too small. In
    // the first two every cell but those of the last row and column is a hole;
    // in the third spikes are, and the growth covers what is between them.
    let rough: Vec<f32> = (0..52 * 52).map(|_| random.unit()).collect();
    let spikes: Vec<f32> = rough
        .iter()
        .enumerate()
        .map(|(i, v)| {
            v / 100.0
                + if (i / 52) % 4 == 0 && (i % 52) % 4 == 0 {
                    50.0
                } else {
                    0.0
                }
        })
        .collect();
    for (cells, p, reach) in [
        (&rough, (1, -1.0, -2.0, 1, 0), 21),
        (&rough, (1, -1.0, -2.0, 4, 0), 23),
        (&spikes, (3, 0.1, -0.1, 1, 3), 25),
        (&spikes, (3, 0.1, -0.1, 1, 6), 28),
    ] {
        let raster = Made {
            cells: cells.clone(),
            ncols: 52,
            nrows: 52,
        };
        let p = parameters(p);
        assert_eq!(p.reach(), reach);
        let filter = |cells: &Cells<'_>| pit_fill(cells, &p);
        let whole = filter(&raster.view());
        let mut short = 0;
        for _ in 0..6 {
            let margin = reach as usize;
            assert!(
                same_in_part(&raster, &mut random, margin, filter, &whole),
                "{p:?}"
            );
            // The spikes need less than the bound.
            let less = if p.reach() > 23 { 21 } else { margin - 1 };
            if !same_in_part(&raster, &mut random, less, filter, &whole) {
                short += 1;
            }
        }
        assert!(short > 0, "{p:?}");
    }
}

#[test]
fn equal_zeros_and_infinities() {
    let window = Window::new(2.0, 1.0).unwrap();
    let of = |values: &[f32], function| {
        let cells = Cells::new(values, values.len(), 1, NODATA).unwrap();
        focal(&cells, &window, function)[1].to_bits()
    };
    for (values, first) in [([0.0, -0.0, -0.0], 0.0f32), ([-0.0, 0.0, 0.0], -0.0)] {
        assert_eq!(of(&values, Function::Min), first.to_bits());
        assert_eq!(of(&values, Function::Max), first.to_bits());
        assert_eq!(of(&values, Function::Sum), 0.0f32.to_bits());
    }
    // The mean of the two in the middle is not a number.
    let ends = [f32::INFINITY, NODATA, f32::NEG_INFINITY];
    for function in [Function::Median, Function::Mean, Function::Sum] {
        assert_eq!(of(&ends, function), NODATA.to_bits(), "{function:?}");
    }
    assert_eq!(of(&ends, Function::Max), f32::INFINITY.to_bits());
}

#[test]
fn the_threads_do_not_change_a_bit() {
    let raster = Made::random(&mut Random(21), 150, 130);
    let window = Window::new(7.0, 1.0).unwrap();
    let p = Parameters::new(5, 0.1, -0.1, 5, 1).unwrap();
    let run = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| {
            let mut all = Vec::new();
            for function in FUNCTIONS {
                all.extend(bits(&focal(&raster.view(), &window, function)));
            }
            all.extend(bits(&pit_fill(&raster.view(), &p)));
            all
        })
    };
    let one = run(1);
    for threads in [2, 3, 8] {
        assert_eq!(one, run(threads), "{threads} threads");
    }
}

#[test]
fn rasters_of_no_cells_one_cell_and_one_line() {
    let window = Window::new(1e6, 1.0).unwrap();
    let huge = Parameters::new(u32::MAX, 0.1, -0.1, u32::MAX, u32::MAX).unwrap();
    assert_eq!(huge.reach(), u32::MAX);
    assert_eq!(Parameters::default().reach(), 23);
    assert_eq!(
        Parameters::default(),
        Parameters::new(3, 0.1, -0.1, 3, 0).unwrap()
    );
    for (ncols, nrows) in [
        (0, 0),
        (0, 5),
        (5, 0),
        (1, 1),
        (1, 40),
        (40, 1),
        (2, 2),
        (3, 3),
    ] {
        for value in [NODATA, 3.5] {
            let raster = Made {
                cells: vec![value; ncols * nrows],
                ncols,
                nrows,
            };
            for function in [Function::Mean, Function::Median, Function::Max] {
                assert_eq!(focal(&raster.view(), &window, function), raster.cells);
            }
            for p in [huge, Parameters::default()] {
                assert_eq!(pit_fill(&raster.view(), &p), raster.cells);
            }
        }
    }
    assert!(Cells::new(&[1.0; 5], 2, 3, NODATA).is_err());
    assert!(Cells::new(&[], usize::MAX, usize::MAX, NODATA).is_err());
    assert!(Parameters::new(0, 0.1, -0.1, 3, 0).is_err());
    assert!(Parameters::new(3, 0.1, -0.1, 0, 0).is_err());
    assert!(Parameters::new(3, f32::NAN, -0.1, 3, 0).is_err());
    assert!(Parameters::new(3, 0.1, f32::NAN, 3, 0).is_err());
}

#[test]
fn a_band_of_a_raster() {
    let area = BoundingBox::new(0.5, 0.5, 2.5, 1.5).unwrap();
    let mut raster = Raster::new(Grid::aligned(&area, 1.0).unwrap(), ["a", "b"]).unwrap();
    raster.bands_mut()[1].cells_mut()[4] = 7.0;
    for (band, sum) in [(0, NODATA), (1, 7.0)] {
        let cells = Cells::of_band(&raster, band).unwrap();
        assert_eq!((cells.ncols(), cells.nrows()), (3, 2));
        assert_eq!(cells.values(), raster.bands()[band].cells());
        assert_eq!(cells.nodata().to_bits(), NODATA.to_bits());
        let window = Window::new(4.0, 1.0).unwrap();
        assert_eq!(focal(&cells, &window, Function::Sum)[4], sum);
    }
    assert!(Cells::of_band(&raster, 2).is_none());
}

/// A raster of the golden files: its name, and each case with lasR's cells.
type Golden = (String, Made, Vec<(String, Vec<f32>)>);

/// The golden files.
fn golden() -> Vec<Golden> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden");
    let read = |path: &str| -> Vec<f32> {
        let bytes = std::fs::read(root.join(path)).unwrap();
        bytes
            .as_chunks()
            .0
            .iter()
            .map(|&b| f32::from_le_bytes(b))
            .collect()
    };
    let cells = read("raster_filters/cells.f32");
    let index = std::fs::read_to_string(root.join("raster_filters/cases.txt")).unwrap();
    let mut rest = &cells[..];
    let mut inputs: Vec<Golden> = Vec::new();
    for line in index.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        if words[0] == "I" {
            let (ncols, nrows): (usize, usize) =
                (words[2].parse().unwrap(), words[3].parse().unwrap());
            let cells = if words[4] == "-" {
                let (cells, after) = rest.split_at(ncols * nrows);
                rest = after;
                cells.to_vec()
            } else {
                // The first band.
                read(&format!("{}.f32", words[4]))[..ncols * nrows].to_vec()
            };
            let made = Made {
                cells,
                ncols,
                nrows,
            };
            inputs.push((words[1].to_owned(), made, Vec::new()));
        } else {
            let (_, made, cases) = inputs.last_mut().unwrap();
            let (cells, after) = rest.split_at(made.cells.len());
            rest = after;
            cases.push((line.to_owned(), cells.to_vec()));
        }
    }
    assert!(rest.is_empty());
    inputs
}

#[test]
fn golden_files_of_lasr() {
    let (mut focals, mut shrunken) = (0, 0);
    // The cells that lasR loses, those that it makes from no data (V310), and
    // others.
    let mut deviations = Vec::new();
    for (name, raster, cases) in golden() {
        for (case, expected) in cases {
            let words: Vec<&str> = case.split(' ').collect();
            let what = format!("{name}, {case}");
            if words[0] == "focal" {
                let function = Function::from_name(words[1]).unwrap();
                let (size, res): (f64, f64) =
                    (words[2].parse().unwrap(), words[3].parse().unwrap());
                let window = Window::new(size, res).unwrap();
                let found = focal(&raster.view(), &window, function);
                focals += 1;
                if size == 0.0 {
                    // V309: no window at all.
                    assert!(expected.iter().all(|&v| v == NODATA), "{what}");
                    assert_same(&found, &raster.cells, raster.ncols, &what);
                } else if size * size / 4.0 < res / 2.0 && window.reach() > 0 {
                    // V295: only the cell itself.
                    shrunken += 1;
                    assert_same(&expected, &raster.cells, raster.ncols, &what);
                    assert_ne!(found, expected, "{what}");
                } else {
                    assert_same(&found, &expected, raster.ncols, &what);
                }
            } else {
                let p = (
                    words[1].parse().unwrap(),
                    words[2].parse().unwrap(),
                    words[3].parse().unwrap(),
                    words[4].parse().unwrap(),
                    words[5].parse().unwrap(),
                );
                let plain = plain_pit_fill(&raster, p, Rule::Lowest);
                assert_same(&plain, &expected, raster.ncols, &what);
                let found = pit_fill(&raster.view(), &parameters(p));
                let (mut lost, mut made, mut other) = (0, 0, 0);
                for (&f, &e) in found.iter().zip(&expected) {
                    match (f.to_bits() == e.to_bits(), f == NODATA, e == NODATA) {
                        (true, ..) => {}
                        (_, false, true) => lost += 1,
                        (_, true, false) => made += 1,
                        _ => other += 1,
                    }
                }
                if lost + made + other > 0 {
                    deviations.push((what, lost, made, other));
                }
            }
        }
    }
    assert_eq!((focals, shrunken), (41, 6));
    let deviations: Vec<_> = deviations
        .iter()
        .map(|(what, lost, made, other)| (what.as_str(), *lost, *made, *other))
        .collect();
    assert_eq!(
        deviations,
        [
            ("high, pit_fill 7 0.2 -0.2 1 2", 0, 3, 0),
            ("flat, pit_fill 3 0.1 -0.1 3 0", 2, 0, 0),
            ("flat, pit_fill 3 0.1 -0.1 3 1", 13, 0, 0),
            ("flat, pit_fill 5 0 0 1 0", 123, 0, 0),
        ]
    );
}
