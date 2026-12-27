//! Crowns by random walkers (FX-37) against a plain implementation of the rule, and by
//! hand.

use std::cell::Cell as Counter;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use lasrust_algo::cells::Cells;
use lasrust_algo::crowns::{Crowns, NONE, Seed};
use lasrust_algo::walker::{Error, Parameters, bytes, walk};
use lasrust_core::Cell;
use lasrust_core::raster::NODATA;

/// SplitMix64.
struct Random(Counter<u64>);

impl Random {
    fn below(&self, n: usize) -> usize {
        self.0.set(self.0.get().wrapping_add(0x9e37_79b9_7f4a_7c15));
        let mut z = self.0.get();
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

struct Heights {
    cells: Vec<f32>,
    ncols: usize,
    size: [f64; 2],
}

impl Heights {
    fn view(&self) -> Cells<'_> {
        let nrows = self.cells.len() / self.ncols;
        Cells::new(&self.cells, self.ncols, nrows, NODATA).unwrap()
    }

    fn walk(&self, seeds: &[Seed], parameters: &Parameters) -> Crowns {
        walk(&self.view(), self.size, seeds, parameters, &|| false).unwrap()
    }
}

fn seed(row: usize, col: usize, height: f64) -> Seed {
    Seed {
        x: col as f64,
        y: -(row as f64),
        height,
        cell: Some(Cell {
            row: row as u32,
            col: col as u32,
        }),
    }
}

type At = (i64, i64);

/// The rule as it is written, on maps: one seed after the other.
fn plain(heights: &Heights, seeds: &[Seed], p: &Parameters) -> Crowns {
    let ncols = heights.ncols as i64;
    let mut z: BTreeMap<At, f64> = BTreeMap::new();
    for (at, &value) in (0..).zip(&heights.cells) {
        if value != NODATA && value.is_finite() && f64::from(value) >= p.th_tree {
            z.insert((at / ncols, at % ncols), f64::from(value));
        }
    }
    let low = z.values().copied().fold(f64::INFINITY, f64::min);
    let high = z.values().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = if high > low { high - low } else { 1.0 };
    for value in z.values_mut() {
        *value = f64::from(((*value - low) / span) as f32);
    }
    let mut owners: BTreeMap<At, usize> = BTreeMap::new();
    for (i, seed) in seeds.iter().enumerate() {
        let Some(cell) = seed.cell else { continue };
        let at = (i64::from(cell.row), i64::from(cell.col));
        if !z.contains_key(&at) || !seed.height.is_finite() {
            continue;
        }
        let of = owners.entry(at).or_insert(i);
        if seeds[*of].height < seed.height {
            *of = i;
        }
    }
    let mut best: BTreeMap<At, (f32, usize)> = BTreeMap::new();
    let nrows = heights.cells.len() as i64 / ncols;
    let reach = heights
        .size
        .map(|side| (p.max_cr / 2.0 / side).ceil() as i64);
    for (&(row, col), &i) in &owners {
        best.insert((row, col), (f32::INFINITY, i));
        let is_free = |&&(r, c): &&At| {
            let (x, y) = (
                (c - col) as f64 * heights.size[0],
                (r - row) as f64 * heights.size[1],
            );
            !owners.contains_key(&(r, c)) && x * x + y * y <= (p.max_cr / 2.0).powi(2)
        };
        let free: Vec<At> = z.keys().filter(is_free).copied().collect();
        let mut x: BTreeMap<At, f32> = free.iter().map(|&at| (at, 0.0)).collect();
        x.insert((row, col), 1.0);
        let sides = [
            (row + reach[1]).min(nrows - 1) - (row - reach[1]).max(0) + 1,
            (col + reach[0]).min(ncols - 1) - (col - reach[0]).max(0) + 1,
        ];
        let side = sides[0].max(sides[1]) as f64;
        let omega = 2.0 / (1.0 + (std::f64::consts::PI / side).sin());
        for _ in 0..200 {
            let mut most = 0.0_f64;
            for &(r, c) in &free {
                let (mut sum, mut weights) = (0.0, 0.0);
                for next in [(r - 1, c), (r + 1, c), (r, c - 1), (r, c + 1)] {
                    let Some(of) = z.get(&next) else { continue };
                    let d = f64::from(z[&(r, c)] as f32 - *of as f32);
                    let w = f64::from(((-p.beta * d * d).exp() + 1e-6) as f32);
                    sum += w * f64::from(x.get(&next).copied().unwrap_or(0.0));
                    weights += w;
                }
                let inverse = if weights > 0.0 {
                    f64::from((1.0 / weights) as f32)
                } else {
                    0.0
                };
                let own = x.get_mut(&(r, c)).unwrap();
                let change = omega * (sum * inverse - f64::from(*own));
                *own += change as f32;
                most = most.max(change.abs());
            }
            if most <= 1e-5 {
                break;
            }
        }
        for at in free {
            let p = x[&at];
            if p > 1e-8 && best.get(&at).is_none_or(|&(of, _)| p > of) {
                best.insert(at, (p, i));
            }
        }
    }
    let mut labels = vec![NONE; heights.cells.len()];
    let mut without: Vec<u32> = (0..seeds.len() as u32).collect();
    for ((r, c), (_, i)) in best {
        let at = (r * ncols + c) as usize;
        if f64::from(heights.cells[at]) >= p.th_cr * seeds[i].height {
            labels[at] = i as u32;
            without.retain(|&label| label != i as u32);
        }
    }
    Crowns { labels, without }
}

fn made(random: &Random) -> (Heights, Vec<Seed>, Parameters) {
    let one_of = |values: &[f64]| values[random.below(values.len())];
    let (ncols, nrows) = (1 + random.below(24), 1 + random.below(24));
    let holes = random.below(4);
    let height = |_| match random.below(20) {
        k if k < holes => [NODATA, f32::NAN, f32::INFINITY][k % 3],
        _ => random.below(120) as f32 / 4.0,
    };
    let heights = Heights {
        cells: (0..ncols * nrows).map(height).collect(),
        ncols,
        size: [one_of(&[0.5, 1.0, 2.0]), one_of(&[0.5, 1.0, 2.0])],
    };
    let seeds = (0..random.below(16)).map(|_| {
        let mut seed = seed(
            random.below(nrows + 1),
            random.below(ncols),
            random.below(30) as f64,
        );
        match random.below(12) {
            0 => seed.cell = None,
            1 => seed.height = f64::NAN,
            _ => {}
        }
        seed
    });
    let parameters = Parameters {
        th_tree: one_of(&[2.0, 0.0, 10.0]),
        th_cr: one_of(&[0.55, 0.0, 1.2]),
        max_cr: one_of(&[20.0, 5.0, 3.0, 0.1]),
        beta: one_of(&[1.0, 0.0, 50.0]),
    };
    (heights, seeds.collect(), parameters)
}

#[test]
fn the_plain_rule_on_any_threads() {
    let random = Random(Counter::new(5));
    let pools = [1, 2, 8].map(|threads| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        pool.build().unwrap()
    });
    let count = if cfg!(miri) { 3 } else { 300 };
    for case in 0..count {
        let (heights, seeds, parameters) = made(&random);
        let expected = plain(&heights, &seeds, &parameters);
        for pool in &pools {
            let view = heights.view();
            let run = || walk(&view, heights.size, &seeds, &parameters, &|| false);
            assert!(pool.install(run).unwrap() == expected, "{case}");
        }
    }
}

/// The order of the seeds does not decide, but between those of one cell and height.
#[test]
fn the_order_of_the_seeds() {
    let random = Random(Counter::new(9));
    for _ in 0..if cfg!(miri) { 1 } else { 50 } {
        let (heights, mut seeds, parameters) = made(&random);
        for (i, seed) in seeds.iter_mut().enumerate() {
            seed.height += i as f64 / 1024.0;
        }
        let one = heights.walk(&seeds, &parameters);
        seeds.reverse();
        let other = heights.walk(&seeds, &parameters);
        let turned = |&label: &u32| match label {
            NONE => NONE,
            label => seeds.len() as u32 - 1 - label,
        };
        let turned: Vec<u32> = other.labels.iter().map(turned).collect();
        assert_eq!(one.labels, turned);
    }
}

/// Two trees with a valley between them: each cell goes to the nearer top, and one that is
/// far below its top to none.
#[test]
fn two_trees() {
    let row = [4.0, 9.0, 10.0, 9.0, 6.0, 8.0, 9.0, 8.0, 1.0];
    let heights = Heights {
        cells: row.to_vec(),
        ncols: 9,
        size: [1.0; 2],
    };
    let seeds = [seed(0, 2, 10.0), seed(0, 6, 9.0)];
    let crowns = heights.walk(&seeds, &Parameters::default());
    // The step from the valley up to 8 is smaller than the one up to 9.
    assert_eq!(crowns.labels, [NONE, 0, 0, 0, 1, 1, 1, 1, NONE]);
    assert_eq!(crowns.without, []);
    // One that is not in the canopy, and the lower of two in one cell.
    let seeds = [seed(0, 8, 5.0), seed(0, 2, 5.0), seed(0, 2, 6.0)];
    let crowns = heights.walk(&seeds, &Parameters::default());
    assert_eq!(crowns.without, [0, 1]);
}

#[test]
fn what_is_refused() {
    let heights = Heights {
        cells: vec![5.0; 9],
        ncols: 3,
        size: [1.0; 2],
    };
    let run = |size, parameters: Parameters, stop: &(dyn Fn() -> bool + Sync)| {
        walk(&heights.view(), size, &[seed(1, 1, 5.0)], &parameters, stop)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    let default = Parameters::default();
    let never = &|| false;
    for (parameters, message) in [
        (
            Parameters {
                beta: -1.0,
                ..default
            },
            "beta is -1, not a finite number of at least 0",
        ),
        (
            Parameters {
                max_cr: 0.0,
                ..default
            },
            "max_cr is 0, not a finite number above 0",
        ),
        (
            Parameters {
                th_cr: f64::NAN,
                ..default
            },
            "th_cr is NaN, not a finite number",
        ),
    ] {
        assert_eq!(run([1.0; 2], parameters, never).unwrap_err(), message);
    }
    assert_eq!(
        run([1.0, 0.0], default, never).unwrap_err(),
        "a cell of 1 by 0 has no area"
    );
    // Before the work, before the window and in it.
    for calls in 0..3 {
        let asked = AtomicUsize::new(0);
        let stop = || asked.fetch_add(1, Ordering::Relaxed) >= calls;
        assert_eq!(
            run([1.0; 2], default, &stop).unwrap_err(),
            Error::Stopped.to_string()
        );
    }
    let [once, each] = bytes([100, 100], [1.0; 2], 10, &default);
    assert!(once > 36 * 100 * 100 && each == 21 * 21 * 48);
}
