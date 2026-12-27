//! Crowns (FX-33) against a plain implementation of the rule, lasR's own
//! (`tests/golden/crowns`, made by `tools/reference/run.sh crowns`), and by hand.

use std::cell::Cell as Counter;
use std::collections::BTreeMap;
use std::path::Path;

use lasrust_algo::cells::Cells;
use lasrust_algo::crowns::{Crowns, Error, NONE, Parameters, Seed, grow};
use lasrust_core::raster::NODATA;
use lasrust_core::{BoundingBox, Cell, Grid};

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

    fn one_of<T: Copy>(&mut self, values: &[T]) -> T {
        values[self.below(values.len())]
    }

    fn shuffle<T>(&mut self, values: &mut [T]) {
        for i in (1..values.len()).rev() {
            values.swap(i, self.below(i + 1));
        }
    }
}

/// Heights with the centres of their columns and rows.
#[derive(Clone)]
struct Heights {
    cells: Vec<f32>,
    x: Vec<f64>,
    y: Vec<f64>,
}

impl Heights {
    /// Cells of 1 from the place 0, 0 on, whose centres are at the halves.
    fn new<const COLS: usize>(rows: &[&[f32; COLS]]) -> Self {
        Self {
            cells: rows.iter().flat_map(|row| **row).collect(),
            x: (0..COLS).map(|col| col as f64 + 0.5).collect(),
            y: (0..rows.len()).map(|row| -(row as f64) - 0.5).collect(),
        }
    }

    fn of_grid(grid: &Grid, cells: Vec<f32>) -> Self {
        let centre = |row, col| grid.centre(Cell { row, col });
        Self {
            cells,
            x: (0..grid.ncols()).map(|col| centre(0, col)[0]).collect(),
            y: (0..grid.nrows()).map(|row| centre(row, 0)[1]).collect(),
        }
    }

    fn view(&self) -> Cells<'_> {
        Cells::new(&self.cells, self.x.len(), self.y.len(), NODATA).unwrap()
    }

    /// A seed at the centre of a cell.
    fn seed(&self, row: usize, col: usize, height: f64) -> Seed {
        Seed {
            x: self.x[col],
            y: self.y[row],
            height,
            cell: Some(cell(row, col)),
        }
    }

    fn grow(&self, seeds: &[Seed], parameters: &Parameters) -> Crowns {
        grow(&self.view(), [&self.x, &self.y], seeds, parameters, &|| {
            false
        })
        .unwrap()
    }

    /// The labels, row by row, `.` for none.
    fn drawn(&self, seeds: &[Seed], parameters: &Parameters) -> (Vec<String>, Vec<u32>) {
        let crowns = self.grow(seeds, parameters);
        let draw = |&label: &u32| match label {
            NONE => '.',
            label => char::from_digit(label, 10).unwrap(),
        };
        let rows = crowns.labels.chunks(self.x.len());
        let rows = rows.map(|row| row.iter().map(draw).collect()).collect();
        (rows, crowns.without)
    }
}

fn cell(row: usize, col: usize) -> Cell {
    Cell {
        row: row as u32,
        col: col as u32,
    }
}

/// The rule as it is written, without anything left out for speed: every region goes
/// over all of its cells in every round.
fn plain(heights: &Heights, seeds: &[Seed], p: &Parameters) -> Crowns {
    let (ncols, nrows) = (heights.x.len() as i64, heights.y.len() as i64);
    let height = |row: i64, col: i64| {
        let inside = (0..nrows).contains(&row) && (0..ncols).contains(&col);
        inside
            .then(|| heights.cells[(row * ncols + col) as usize])
            .filter(|v| *v != NODATA && v.is_finite())
            .map(f64::from)
    };
    let mut owners: BTreeMap<(i64, i64), usize> = BTreeMap::new();
    for (i, seed) in seeds.iter().enumerate() {
        let Some(at) = seed.cell.map(|c| (i64::from(c.row), i64::from(c.col))) else {
            continue;
        };
        if height(at.0, at.1).is_none() || !seed.height.is_finite() {
            continue;
        }
        if owners
            .get(&at)
            .is_none_or(|&of| seeds[of].height < seed.height)
        {
            owners.insert(at, i);
        }
    }
    let mut labels: BTreeMap<(i64, i64), usize> = owners.clone();
    let mut regions: Vec<(usize, Vec<(i64, i64)>)> =
        owners.iter().map(|(&at, &i)| (i, vec![at])).collect();
    loop {
        let mut grown = false;
        for (i, region) in &mut regions {
            let seed = &seeds[*i];
            for k in 0..region.len() {
                let sum: f64 = region.iter().map(|&(r, c)| height(r, c).unwrap()).sum();
                let mean = sum / region.len() as f64;
                let limit = (seed.height * p.th_seed).min(mean * p.th_cr);
                let (row, col) = region[k];
                for (r, c) in [
                    (row - 1, col),
                    (row, col - 1),
                    (row, col + 1),
                    (row + 1, col),
                ] {
                    let Some(v) = height(r, c) else { continue };
                    let dx = heights.x[c as usize] - seed.x;
                    let dy = heights.y[r as usize] - seed.y;
                    if !labels.contains_key(&(r, c))
                        && v > p.th_tree
                        && v > limit
                        && v <= seed.height + seed.height * 0.05
                        && ((dx * dx + dy * dy) as f32)
                            < ((p.max_cr / 2.0).powi(2) * (1.0 - 1e-6)) as f32
                    {
                        labels.insert((r, c), *i);
                        region.push((r, c));
                        grown = true;
                    }
                }
            }
        }
        if !grown {
            break;
        }
    }
    let label = |i: i64| labels.get(&(i / ncols, i % ncols));
    Crowns {
        labels: (0..ncols * nrows)
            .map(|i| label(i).map_or(NONE, |&l| l as u32))
            .collect(),
        without: (0..seeds.len() as u32)
            .filter(|&i| !owners.values().any(|&of| of == i as usize))
            .collect(),
    }
}

/// Heights and seeds of all kinds: smooth crowns, steps that make many equal ones,
/// noise, gaps, heights below 0 and such that are not finite; seeds beside the centres,
/// in one cell, without data, outside, and with a height that is not that of their cell.
fn nasty(random: &mut Random) -> (Heights, Vec<Seed>, Parameters) {
    let (nrows, ncols) = (1 + random.below(14), 1 + random.below(14));
    let res = random.one_of(&[1.0, 0.5, 0.1, 3.0]);
    let [west, north] = random.one_of(&[[0.0, 0.0], [481_260.0, 3_813_010.0], [-1e7, 1e7]]);
    let steps = random.one_of(&[2, 5, 40, 3000]);
    let kind = random.below(4);
    let gaps = random.one_of(&[0, 5, 40]);
    let mut cells = Vec::new();
    for row in 0..nrows {
        for col in 0..ncols {
            let noise = random.below(steps) as f64 / steps as f64;
            let wave = 2.0 + (row as f64 / 1.7).sin() + (col as f64 / 2.1).cos();
            let value = match kind {
                0 => 20.0 * noise,
                1 => 5.0 * wave + noise,
                2 => 10.0 + 10.0 * noise,
                _ => 10.0 * noise - 5.0,
            };
            cells.push(match random.below(100) {
                n if n < gaps => NODATA,
                99 => random.one_of(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -0.0]),
                _ => value as f32,
            });
        }
    }
    let heights = Heights {
        cells,
        x: (0..ncols).map(|c| west + (c as f64 + 0.5) * res).collect(),
        y: (0..nrows).map(|r| north - (r as f64 + 0.5) * res).collect(),
    };
    let count = random.one_of(&[0, 1, 2, 5, 30]);
    let seeds = (0..count)
        .map(|_| {
            let (row, col) = (random.below(nrows), random.below(ncols));
            let of_cell = f64::from(heights.cells[row * ncols + col]);
            let mut seed = heights.seed(row, col, of_cell);
            if random.below(3) == 0 {
                seed.x += (random.below(9) as f64 - 4.0) / 10.0 * res;
                seed.y += (random.below(9) as f64 - 4.0) / 10.0 * res;
                seed.height += random.below(3) as f64;
            }
            match random.below(40) {
                0 => seed.cell = None,
                1 => seed.cell = Some(cell(nrows, col)),
                2 => seed.cell = Some(cell(row, ncols)),
                3 => seed.cell = Some(cell(u32::MAX as usize, u32::MAX as usize)),
                4 => seed.height = random.one_of(&[f64::NAN, f64::INFINITY, 1e308, -1e308, 0.0]),
                5 => seed.x = f64::NAN,
                _ => {}
            }
            seed
        })
        .collect();
    let parameters = Parameters {
        th_tree: random.one_of(&[2.0, 0.0, -10.0, 8.0, f64::NEG_INFINITY]),
        th_seed: random.one_of(&[0.45, 0.0, 0.9, 1.0, -1.0, 1e300]),
        th_cr: random.one_of(&[0.55, 0.0, 0.9, 1.0, 1.1, -1.0]),
        max_cr: res * random.one_of(&[20.0, 4.0, 6.0, 5.0, 0.0, 1e9, 1e200]),
    };
    (heights, seeds, parameters)
}

#[test]
fn random_rasters_have_the_crowns_of_the_plain_rule() {
    let mut random = Random(1);
    let mut joined = 0;
    for case in 0..if cfg!(miri) { 20 } else { 4000 } {
        let (heights, seeds, parameters) = nasty(&mut random);
        let crowns = heights.grow(&seeds, &parameters);
        let expected = plain(&heights, &seeds, &parameters);
        assert_eq!(crowns, expected, "case {case}: {parameters:?}");
        joined += crowns.labels.iter().filter(|&&l| l != NONE).count();
        joined -= seeds.len() - crowns.without.len();
    }
    assert!(
        cfg!(miri) || joined > 20_000,
        "{joined} cells joined a seed"
    );
}

/// The order of the list decides between equal seeds of one cell alone.
#[test]
fn the_order_of_the_seeds_does_not_matter() {
    let mut random = Random(2);
    for case in 0..if cfg!(miri) { 5 } else { 1000 } {
        let (heights, mut seeds, parameters) = nasty(&mut random);
        let equal = |a: &Seed, b: &Seed| a.cell == b.cell && a.height == b.height;
        let mut kept: Vec<Seed> = Vec::new();
        seeds.retain(|seed| {
            let new = !kept.iter().any(|k| equal(k, seed));
            kept.push(*seed);
            new
        });
        let mut order: Vec<usize> = (0..seeds.len()).collect();
        random.shuffle(&mut order);
        let shuffled: Vec<Seed> = order.iter().map(|&i| seeds[i]).collect();
        let first = heights.grow(&seeds, &parameters);
        let second = heights.grow(&shuffled, &parameters);
        let back = |label: &u32| match *label {
            NONE => NONE,
            label => order[label as usize] as u32,
        };
        let labels: Vec<u32> = second.labels.iter().map(back).collect();
        let mut without: Vec<u32> = second.without.iter().map(back).collect();
        without.sort_unstable();
        assert_eq!(first, Crowns { labels, without }, "case {case}");
    }
}

/// Limits that no height or place of these tests meets by accident.
const OPEN: Parameters = Parameters {
    th_tree: 0.0,
    th_seed: 0.0,
    th_cr: 0.0,
    max_cr: 1000.0,
};

#[test]
fn a_cell_at_a_limit_is_outside_but_for_the_highest() {
    // The one below, at and above each limit are the largest f32 below it, itself and
    // the smallest above.
    let around = |limit: f32| [limit.next_down(), limit, limit.next_up()];
    let joins = |seed: f64, cell: f32, value: f32, parameters: &Parameters| {
        let heights = Heights::new(&[&[cell, value]]);
        let crowns = heights.grow(&[heights.seed(0, 0, seed)], parameters);
        crowns.labels[1] == 0
    };
    let of = |seed: f64, cell: f32, limit: f32, parameters: Parameters| {
        around(limit).map(|value| joins(seed, cell, value, &parameters))
    };
    // th_tree.
    let th_tree = Parameters {
        th_tree: 2.0,
        ..OPEN
    };
    assert_eq!(of(20.0, 20.0, 2.0, th_tree), [false, false, true]);
    // Half of the seed, which is lower than the whole mean, and the other way round.
    let th_seed = Parameters {
        th_seed: 0.5,
        th_cr: 1.0,
        ..OPEN
    };
    assert_eq!(of(20.0, 20.0, 10.0, th_seed), [false, false, true]);
    let th_cr = Parameters {
        th_seed: 1.0,
        th_cr: 0.5,
        ..OPEN
    };
    assert_eq!(of(20.0, 16.0, 8.0, th_cr), [false, false, true]);
    // 1.05 times the height of the seed: 21, which joins.
    assert_eq!(of(20.0, 20.0, 21.0, OPEN), [true, true, false]);
}

#[test]
fn a_cell_at_half_of_max_cr_is_outside() {
    let heights = Heights::new(&[&[9.0; 9]; 9]);
    let centre = heights.seed(4, 4, 9.0);
    let cells = |max_cr: f64, seed: Seed| {
        let parameters = Parameters { max_cr, ..OPEN };
        let labels = heights.grow(&[seed], &parameters).labels;
        labels.iter().filter(|&&label| label == 0).count()
    };
    // Its own cell, whatever max_cr is, the four beside it from above 2 on, the four at
    // the corners from above 2.83, and 3, 4 at a distance of 5.
    assert_eq!(cells(0.0, centre), 1);
    assert_eq!(cells(2.0, centre), 1);
    assert_eq!(cells(2.001, centre), 5);
    assert_eq!(cells(2.9, centre), 9);
    let within = |d: i32| {
        let all = (-4..=4).flat_map(|r: i32| (-4..=4).map(move |c: i32| r * r + c * c));
        all.filter(|&square| square < d).count()
    };
    assert_eq!(cells(10.0, centre), within(25));
    assert_eq!(cells(10.001, centre), within(26));
    // From the place of the seed, not from its cell: 0.3 to the west, the cell to the
    // west is at 0.7 and that to the east at 1.3.
    let mut beside = centre;
    beside.x -= 0.3;
    assert_eq!(cells(1.5, beside), 2);
    let mut beside = centre;
    beside.y += 0.3;
    assert_eq!(cells(1.5, beside), 2);
}

/// Cells of 0.1 have centres that are no binary fractions, whose last bits depend on the
/// edge that a chunk begins at: those at the limit are outside from everywhere.
#[test]
fn the_last_bits_of_a_centre_decide_nothing() {
    for (res, cells) in [(0.1, 10u32), (0.3, 6), (1.0 / 3.0, 4)] {
        for shift in 0..200u32 {
            let west = 481_260.0 + f64::from(shift) * res;
            let n = 2 * cells + 3;
            let place = |i: u32| west + (f64::from(i) + 0.5) * res;
            let heights = Heights {
                cells: vec![9.0; n as usize],
                x: (0..n).map(place).collect(),
                y: vec![0.0],
            };
            let middle = heights.seed(0, n as usize / 2, 9.0);
            let max_cr = 2.0 * f64::from(cells) * res;
            let labels = heights.grow(&[middle], &Parameters { max_cr, ..OPEN });
            let found = labels.labels.iter().filter(|&&l| l == 0).count();
            assert_eq!(found, 2 * cells as usize - 1, "{res} from {west}");
        }
    }
}

/// Nor where the square of the limit lies between two `f32`, one of which the squares of
/// the distances can be rounded to.
#[test]
fn a_limit_between_two_f32_is_outside_from_every_origin() {
    for (res, cells) in [(1.57, 13_u32), (0.57, 7), (0.05, 31), (2.31, 5)] {
        for shift in 0..400_u32 {
            let west = 481_260.0 + f64::from(shift) * res;
            let n = 2 * cells + 3;
            let place = |i: u32| west + (f64::from(i) + 0.5) * res;
            let heights = Heights {
                cells: vec![9.0; n as usize],
                x: (0..n).map(place).collect(),
                y: vec![0.0],
            };
            let middle = heights.seed(0, n as usize / 2, 9.0);
            let of = |max_cr: f64| {
                let labels = heights.grow(&[middle], &Parameters { max_cr, ..OPEN });
                labels.labels.iter().filter(|&&l| l == 0).count()
            };
            let max_cr = 2.0 * f64::from(cells) * res;
            assert_eq!(of(max_cr), 2 * cells as usize - 1, "{res} from {west}");
            // A hundred thousandth more is enough to have it.
            let more = max_cr * (1.0 + 1e-5);
            assert_eq!(of(more), 2 * cells as usize + 1, "{res} from {west}");
        }
    }
}

/// The mean that counts is that before the four neighbours of a cell are looked at, and
/// is taken anew for the next cell.
#[test]
fn the_mean_is_taken_before_the_neighbours() {
    let parameters = Parameters {
        th_seed: 1.0,
        th_cr: 0.5,
        ..OPEN
    };
    // Around 10 the limit is 5. 6 joins from the north, after which the mean is 8, and 4.5
    // is above its half, but not above 5: it joins in the next round.
    let heights = Heights::new(&[&[1.0, 6.0, 1.0], &[4.5, 10.0, 1.0], &[4.6, 1.0, 1.0]]);
    let seeds = [heights.seed(1, 1, 10.0)];
    assert_eq!(heights.drawn(&seeds, &parameters).0, [".0.", "00.", "0.."]);
    // One that takes the cell first keeps it, although the other would be let in too.
    let heights = Heights::new(&[&[1.0, 6.0, 1.0], &[4.5, 10.0, 1.0], &[5.0, 1.0, 1.0]]);
    let seeds = [heights.seed(1, 1, 10.0), heights.seed(2, 0, 5.0)];
    assert_eq!(heights.drawn(&seeds, &parameters).0, [".0.", "10.", "1.."]);
}

/// Between two seeds the one whose cell comes first takes the cell in the middle.
#[test]
fn the_crowns_grow_in_the_order_of_their_cells() {
    let heights = Heights::new(&[&[9.0; 5]; 1]);
    let seeds = [heights.seed(0, 4, 9.0), heights.seed(0, 0, 9.0)];
    assert_eq!(heights.drawn(&seeds, &OPEN).0, ["11100"]);
    let heights = Heights::new(&[&[9.0]; 5]);
    let seeds = [heights.seed(4, 0, 9.0), heights.seed(0, 0, 9.0)];
    assert_eq!(heights.drawn(&seeds, &OPEN).0, ["1", "1", "1", "0", "0"]);
    // The row counts before the column.
    let heights = Heights::new(&[&[1.0, 9.0], &[9.0, 9.0]]);
    let seeds = [heights.seed(1, 0, 9.0), heights.seed(0, 1, 9.0)];
    let parameters = Parameters {
        th_tree: 5.0,
        ..OPEN
    };
    assert_eq!(heights.drawn(&seeds, &parameters).0, [".1", "01"]);
}

#[test]
fn neighbours_join_across_sides_alone() {
    let heights = Heights::new(&[&[9.0, 1.0, 9.0], &[1.0, 9.0, 1.0], &[9.0, 1.0, 9.0]]);
    let parameters = Parameters {
        th_tree: 5.0,
        ..OPEN
    };
    let seeds = [heights.seed(1, 1, 9.0)];
    assert_eq!(heights.drawn(&seeds, &parameters).0, ["...", ".0.", "..."]);
    // Nor is the last cell of a row beside the first of the next.
    let heights = Heights::new(&[&[1.0, 1.0, 9.0], &[9.0, 1.0, 1.0]]);
    let seeds = [heights.seed(0, 2, 9.0)];
    assert_eq!(heights.drawn(&seeds, &parameters).0, ["..0", "..."]);
}

#[test]
fn of_two_seeds_in_one_cell_the_higher_has_the_crown() {
    let heights = Heights::new(&[&[8.0, 8.0, 8.0]]);
    let [low, high] = [8.0, 9.0].map(|height| heights.seed(0, 1, height));
    let drawn = |seeds: &[Seed]| heights.drawn(seeds, &OPEN);
    assert_eq!(drawn(&[low, high]), (vec!["111".into()], vec![0]));
    assert_eq!(drawn(&[high, low]), (vec!["000".into()], vec![1]));
    // Of equal ones the first; each that lost is counted once.
    assert_eq!(drawn(&[high, high, low]), (vec!["000".into()], vec![1, 2]));
    let all = [low, high, low, high];
    assert_eq!(drawn(&all), (vec!["111".into()], vec![0, 2, 3]));
    // One that has no height does not take the cell from one that has.
    let nan = heights.seed(0, 1, f64::NAN);
    let infinite = heights.seed(0, 1, f64::INFINITY);
    let all = [nan, low, infinite];
    assert_eq!(drawn(&all), (vec!["111".into()], vec![0, 2]));
}

#[test]
fn seeds_without_data_or_outside_have_no_crown() {
    let n = NODATA;
    let heights = Heights::new(&[
        &[9.0, n, 9.0],
        &[9.0, f32::NAN, 9.0],
        &[f32::INFINITY, 9.0, 9.0],
    ]);
    let mut seeds = vec![
        heights.seed(0, 1, 9.0),
        heights.seed(1, 1, 9.0),
        heights.seed(2, 0, 9.0),
        heights.seed(0, 0, 9.0),
    ];
    for outside in [
        None,
        Some(cell(3, 0)),
        Some(cell(0, 3)),
        Some(cell(u32::MAX as usize, 0)),
    ] {
        seeds.push(Seed {
            cell: outside,
            ..heights.seed(0, 0, 9.0)
        });
    }
    assert_eq!(
        heights.drawn(&seeds, &OPEN),
        (
            vec!["3..".into(), "3..".into(), "...".into()],
            vec![0, 1, 2, 4, 5, 6, 7]
        )
    );
}

/// A seed that is lower than th_tree has its cell, and may have others.
#[test]
fn a_seed_has_its_cell_whatever_its_height() {
    let heights = Heights::new(&[&[1.0, 3.0, 1.0]]);
    let parameters = Parameters {
        th_tree: 2.0,
        ..OPEN
    };
    let seeds = [heights.seed(0, 0, 1.0), heights.seed(0, 2, 3.0)];
    assert_eq!(heights.drawn(&seeds, &parameters).0, ["011"]);
}

#[test]
fn an_empty_raster_has_no_crowns() {
    for (x, y) in [
        (vec![], vec![]),
        (vec![0.5; 3], vec![]),
        (vec![], vec![0.5; 3]),
    ] {
        let empty = Heights {
            cells: Vec::new(),
            x,
            y,
        };
        let seed = Seed {
            x: 0.0,
            y: 0.0,
            height: 9.0,
            cell: Some(cell(0, 0)),
        };
        let crowns = empty.grow(&[seed], &OPEN);
        assert_eq!((crowns.labels, crowns.without), (vec![], vec![0]));
    }
    let gaps = Heights::new(&[&[NODATA; 3]; 2]);
    let crowns = gaps.grow(&[], &OPEN);
    assert_eq!((crowns.labels, crowns.without), (vec![NONE; 6], vec![]));
}

#[test]
fn what_makes_no_sense_is_refused() {
    let heights = Heights::new(&[&[9.0, 9.0]]);
    let run = |centres: [&[f64]; 2], parameters: &Parameters| {
        grow(&heights.view(), centres, &[], parameters, &|| false).map_err(|e| e.to_string())
    };
    let good = [&heights.x[..], &heights.y];
    let with = |change: fn(&mut Parameters)| {
        let mut parameters = Parameters::default();
        change(&mut parameters);
        run(good, &parameters).unwrap_err()
    };
    assert_eq!(
        with(|p| p.th_tree = f64::NAN),
        "th_tree is NaN, not a number"
    );
    assert_eq!(
        with(|p| p.th_seed = f64::INFINITY),
        "th_seed is inf, not a finite number"
    );
    assert_eq!(
        with(|p| p.th_cr = f64::NAN),
        "th_cr is NaN, not a finite number"
    );
    for value in [-1.0, f64::NAN, f64::INFINITY] {
        let parameters = Parameters {
            max_cr: value,
            ..Parameters::default()
        };
        assert_eq!(
            run(good, &parameters).unwrap_err(),
            format!("max_cr is {value}, not a finite number of at least 0")
        );
    }
    let long = [0.5; 3];
    for centres in [[&long, good[1]], [good[0], &long[..]]] {
        let said = run(centres, &OPEN).unwrap_err();
        assert!(
            said.ends_with("of a raster of 2 columns and 1 rows"),
            "{said}"
        );
    }
}

/// Told to stop at any of the times at which it asks, it ends with that error and asks
/// no more.
#[test]
fn it_can_be_stopped_wherever_it_asks() {
    let side = if cfg!(miri) { 30 } else { 300 };
    let heights = Heights {
        cells: vec![9.0; side * side],
        x: (0..side).map(|i| i as f64).collect(),
        y: (0..side).map(|i| i as f64).collect(),
    };
    let seeds = [heights.seed(side / 2, side / 2, 9.0)];
    let run = |last: usize| {
        let asked = Counter::new(0);
        let stop = || asked.replace(asked.get() + 1) >= last;
        let made = grow(
            &heights.view(),
            [&heights.x, &heights.y],
            &seeds,
            &OPEN,
            &stop,
        );
        (made, asked.get())
    };
    let (whole, asks) = run(usize::MAX);
    assert!(whole.is_ok());
    assert!(cfg!(miri) || asks >= side * side / (1 << 14), "{asks}");
    for last in 0..asks {
        assert_eq!(run(last), (Err(Error::Stopped), last + 1));
    }
    assert_eq!(run(asks), (whole, asks));
}

/// Every cell as lasR has it, on its two fixtures and on made ones, but for those that
/// V442 is about, of which none is here.
#[test]
#[cfg_attr(miri, ignore = "reads files")]
fn golden_files_of_lasr() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/crowns");
    let index = std::fs::read_to_string(directory.join("cases.txt")).unwrap();
    let bytes = std::fs::read(directory.join("cells.bin")).unwrap();
    let mut rest = &bytes[..];
    let mut take = |count: usize| {
        let (these, after) = rest.split_at(count);
        rest = after;
        these
    };
    let mut raster: Option<(String, Grid, Heights)> = None;
    let (mut cases, mut in_crowns) = (0, 0);
    for line in index.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        let number = |i: usize| words[i].parse::<f64>().unwrap();
        if words[0] == "I" {
            let [west, north, res] = [4, 5, 6].map(number);
            let (ncols, nrows) = (number(2) as usize, number(3) as usize);
            // A quarter of a cell inside, which the grid aligns to its cells.
            let bbox = BoundingBox::new(
                west + 0.25 * res,
                north - (number(3) - 0.25) * res,
                west + (number(2) - 0.25) * res,
                north - 0.25 * res,
            );
            let grid = Grid::aligned(&bbox.unwrap(), res).unwrap();
            assert_eq!(
                (grid.ncols() as usize, grid.nrows() as usize),
                (ncols, nrows)
            );
            let (cells, _) = take(4 * ncols * nrows).as_chunks();
            let cells = cells.iter().map(|&b| f32::from_le_bytes(b)).collect();
            raster = Some((words[1].into(), grid, Heights::of_grid(&grid, cells)));
            continue;
        }
        let (name, grid, heights) = raster.as_ref().unwrap();
        let [th_tree, th_seed, th_cr, max_cr] = [1, 2, 3, 4].map(number);
        let parameters = Parameters {
            th_tree,
            th_seed,
            th_cr,
            max_cr,
        };
        let (places, _) = take(24 * number(5) as usize).as_chunks::<8>();
        let places: Vec<f64> = places.iter().map(|&b| f64::from_le_bytes(b)).collect();
        let seeds: Vec<Seed> = places
            .chunks(3)
            .map(|p| Seed {
                x: p[0],
                y: p[1],
                height: p[2],
                cell: grid.cell(p[0], p[1]),
            })
            .collect();
        let (labels, _) = take(2 * heights.cells.len()).as_chunks();
        let labels = labels.iter().map(|&b| match u16::from_le_bytes(b) {
            u16::MAX => NONE,
            label => label.into(),
        });
        let crowns = heights.grow(&seeds, &parameters);
        assert_eq!(crowns.without, [0; 0], "{name}: {line}");
        let differ = labels.zip(&crowns.labels).filter(|(l, c)| l != *c).count();
        assert_eq!(differ, 0, "{name}: {line}");
        in_crowns += crowns.labels.iter().filter(|&&l| l != NONE).count();
        cases += 1;
    }
    assert!(rest.is_empty());
    println!("{cases} cases, {in_crowns} cells in crowns");
    assert!(cases >= 20 && in_crowns > 100_000, "{cases}, {in_crowns}");
}
