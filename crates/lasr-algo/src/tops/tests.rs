use std::sync::LazyLock;
use std::sync::atomic::AtomicUsize;

use rayon::{ThreadPool, ThreadPoolBuilder};

use super::*;

/// A deterministic sequence (SplitMix64).
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }
}

static POOLS: LazyLock<[ThreadPool; 3]> = LazyLock::new(|| {
    [1, 2, 8].map(|threads| {
        let pool = ThreadPoolBuilder::new().num_threads(threads);
        pool.build().unwrap()
    })
});

#[derive(Clone, Default)]
struct Cloud {
    x: Vec<i32>,
    y: Vec<i32>,
    values: Vec<f64>,
}

impl Cloud {
    fn new(points: &[(i32, i32, f64)]) -> Self {
        Self {
            x: points.iter().map(|p| p.0).collect(),
            y: points.iter().map(|p| p.1).collect(),
            values: points.iter().map(|p| p.2).collect(),
        }
    }

    fn len(&self) -> usize {
        self.x.len()
    }

    /// The tops, the same with every number of threads.
    fn tops(&self, tops: &Tops, scaling: Scaling, mask: Option<&Mask>) -> Vec<usize> {
        let found = POOLS.each_ref().map(|pool| {
            pool.install(|| {
                tops.of_points([&self.x, &self.y], [scaling; 2], mask, |p| self.values[p])
                    .unwrap()
            })
        });
        assert_eq!(found[0], found[1]);
        assert_eq!(found[0], found[2]);
        assert_eq!(found[0].len(), self.len());
        found[0].iter().collect()
    }

    /// The tops by the words of FX-30, over all pairs. `window` is that of a value in
    /// steps, and so are the distances, which makes them whole.
    fn all_pairs(
        &self,
        min_height: f64,
        mask: Option<&Mask>,
        window: impl Fn(f64) -> f64,
    ) -> Vec<usize> {
        let counts = |p: usize| mask.is_none_or(|m| m.contains(p));
        let excludes = |q: usize, p: usize| {
            let along = [&self.x, &self.y].map(|c| f64::from(c[p]) - f64::from(c[q]));
            let square = along[0] * along[0] + along[1] * along[1];
            let window = window(self.values[p]);
            let higher = self.values[q] > self.values[p];
            let before = self.values[q] == self.values[p] && q < p;
            counts(q) && 4.0 * square < window * window && (higher || before)
        };
        (0..self.len())
            .filter(|&p| counts(p) && self.values[p] >= min_height)
            .filter(|&p| !(0..self.len()).any(|q| excludes(q, p)))
            .collect()
    }
}

fn fixed(window: f64, min_height: f64) -> Tops {
    let windows = Windows::fixed(window).unwrap();
    Tops {
        min_height,
        windows,
    }
}

const ONE: Scaling = Scaling::IDENTITY;

/// Points of several kinds: `spread` steps wide, of `heights` different heights, on
/// places a multiple of `every` steps apart, some with no height or an infinite one.
fn random(random: &mut Random, n: usize, spread: u64, every: i32, heights: u64) -> Cloud {
    let points: Vec<_> = (0..n)
        .map(|_| {
            let mut along = || (random.below(spread) as i32 - spread as i32 / 2) * every;
            let (x, y) = (along(), along());
            let value = match random.below(60) {
                0 => f64::NAN,
                1 => f64::INFINITY,
                2 => f64::NEG_INFINITY,
                3 => -0.0,
                _ => random.below(heights) as f64 / 4.0,
            };
            (x, y, value)
        })
        .collect();
    Cloud::new(&points)
}

#[test]
fn the_tops_are_those_of_a_search_through_all_points() {
    let mut r = Random(7);
    let centimetres = Scaling::new(0.01, 4_321_000.0).unwrap();
    let mut found = 0;
    for round in 0..25 {
        let n = [2, 1, 40, 200, 400][round % 5];
        let (spread, every) = [(1, 1), (12, 1), (60, 1), (900, 7), (40, 30)][round / 5 % 5];
        let heights = [1, 3, 40, 100_000][round % 4];
        let cloud = random(&mut r, n, spread, every, heights);
        let mask = (round % 3 == 0).then(|| Mask::from_fn(n, |_| r.below(4) > 0));
        for steps in [1.0, 2.0, 5.0, 10.0, 60.0, 400.0, 100_000.0] {
            let expected = cloud.all_pairs(0.0, mask.as_ref(), |_| steps);
            assert_eq!(
                cloud.tops(&fixed(steps, 0.0), ONE, mask.as_ref()),
                expected,
                "round {round}, window {steps}"
            );
            // The same in steps of a size that has no exact binary value.
            let tops = fixed(steps / 100.0, 0.0);
            assert_eq!(cloud.tops(&tops, centimetres, mask.as_ref()), expected);
            found += expected.len();
        }
    }
    assert!(found > 1_500, "{found}");
}

#[test]
fn windows_that_vary_are_those_of_each_point() {
    let mut r = Random(8);
    for round in 0..40 {
        let cloud = random(&mut r, 400, [12, 60, 300][round % 3], 1, 80);
        // Interpolated without rounding: the values are quarters.
        let table: Vec<f64> = (0..1 + r.below(5))
            .map(|_| 1.0 + r.below(40) as f64)
            .collect();
        let windows = Windows::table(2.0, 4.0, table).unwrap();
        let expected = cloud.all_pairs(1.0, None, |v| windows.at(v));
        let tops = Tops {
            min_height: 1.0,
            windows,
        };
        assert_eq!(cloud.tops(&tops, ONE, None), expected, "round {round}");
    }
}

#[test]
fn a_part_with_half_the_window_around_has_the_tops_of_the_whole() {
    let mut r = Random(9);
    for round in 0..8 {
        let cloud = random(&mut r, 1000, 200, 1, [5, 1000][round % 2]);
        let windows = Windows::table(0.0, 1.0, vec![9.0, 30.0, 20.0]).unwrap();
        // One less than half of the largest window is all that is nearer.
        let buffer = 14;
        assert_eq!(windows.largest(), 30.0);
        let tops = Tops {
            min_height: 0.5,
            windows,
        };
        let whole = cloud.tops(&tops, ONE, None);
        let mut parts = Vec::new();
        for (west, east) in [(-100, -31), (-30, 24), (25, 100)] {
            let numbers: Vec<usize> = (0..cloud.len())
                .filter(|&p| (west - buffer..=east + buffer).contains(&cloud.x[p]))
                .collect();
            let points: Vec<_> = numbers
                .iter()
                .map(|&p| (cloud.x[p], cloud.y[p], cloud.values[p]))
                .collect();
            let part = Cloud::new(&points).tops(&tops, ONE, None);
            let own = part.into_iter().map(|p| numbers[p]);
            parts.extend(own.filter(|&p| (west..=east).contains(&cloud.x[p])));
        }
        parts.sort_unstable();
        assert_eq!(parts, whole, "round {round}");
    }
}

#[test]
fn of_equal_heights_the_first_in_the_window_counts() {
    // Three in a row, each in the window of the next: lasR has the first and the third.
    let row = Cloud::new(&[(0, 0, 9.0), (2, 0, 9.0), (4, 0, 9.0)]);
    assert_eq!(row.tops(&fixed(6.0, 0.0), ONE, None), [0]);
    // The one in the middle first.
    let row = Cloud::new(&[(2, 0, 9.0), (0, 0, 9.0), (4, 0, 9.0)]);
    assert_eq!(row.tops(&fixed(6.0, 0.0), ONE, None), [0]);
    // The ends first: neither sees the other.
    let row = Cloud::new(&[(0, 0, 9.0), (4, 0, 9.0), (2, 0, 9.0)]);
    assert_eq!(row.tops(&fixed(6.0, 0.0), ONE, None), [0, 1]);
    // A long row has one.
    let row: Vec<_> = (0..1000).map(|x| (x, 0, 9.0)).collect();
    assert_eq!(Cloud::new(&row).tops(&fixed(6.0, 0.0), ONE, None), [0]);
    // Copies: the first of all, also of zeros of two signs, and the higher one before all.
    let copies = Cloud::new(&[(5, 5, 0.0), (5, 5, -0.0), (5, 5, 0.0)]);
    assert_eq!(copies.tops(&fixed(6.0, 0.0), ONE, None), [0]);
    let copies = Cloud::new(&[(5, 5, 1.0), (5, 5, 2.0), (5, 5, 2.0)]);
    assert_eq!(copies.tops(&fixed(6.0, 0.0), ONE, None), [1]);
}

#[test]
fn a_point_at_half_the_window_is_outside() {
    let cloud = Cloud::new(&[(0, 0, 9.0), (3, 4, 10.0)]);
    let hundredth = Scaling::new(0.01, 500_000.0).unwrap();
    for (scaling, size) in [(ONE, 1.0), (hundredth, 0.01)] {
        for (steps, expected) in [(9.99, vec![0, 1]), (10.0, vec![0, 1]), (10.01, vec![1])] {
            assert_eq!(
                cloud.tops(&fixed(steps * size, 0.0), scaling, None),
                expected
            );
        }
    }
    // Steps whose squares are among the smallest numbers, and not exact.
    for i in 1..=50 {
        let size = f64::from(i) * 1e-162;
        let scaling = Scaling::new(size, 0.0).unwrap();
        assert_eq!(cloud.tops(&fixed(10.0 * size, 0.0), scaling, None), [0, 1]);
    }
}

#[test]
fn values_that_are_no_numbers_or_too_low() {
    let nan = f64::NAN;
    let cloud = Cloud::new(&[(0, 0, nan), (1, 0, 2.0), (2, 0, nan), (90, 0, 1.75)]);
    assert_eq!(cloud.tops(&fixed(6.0, 2.0), ONE, None), [1]);
    assert_eq!(cloud.tops(&fixed(6.0, 2.25), ONE, None), []);
    assert_eq!(
        cloud.tops(&fixed(6.0, f64::NEG_INFINITY), ONE, None),
        [1, 3]
    );
    assert_eq!(cloud.tops(&fixed(6.0, nan), ONE, None), []);
    let infinite = f64::INFINITY;
    let cloud = Cloud::new(&[(0, 0, infinite), (1, 0, infinite), (2, 0, 1e300)]);
    assert_eq!(cloud.tops(&fixed(6.0, 2.0), ONE, None), [0]);
    // A point that the mask leaves out hides none.
    let mask = Mask::from_fn(3, |p| p == 2);
    assert_eq!(cloud.tops(&fixed(6.0, 2.0), ONE, Some(&mask)), [2]);
}

#[test]
fn each_point_is_judged_by_its_own_window() {
    // The higher one sees the lower, not the other way round.
    let cloud = Cloud::new(&[(0, 0, 5.0), (4, 0, 10.0)]);
    let tops = |table: [f64; 2]| Tops {
        min_height: 0.0,
        windows: Windows::table(5.0, 5.0, table.to_vec()).unwrap(),
    };
    assert_eq!(cloud.tops(&tops([4.0, 40.0]), ONE, None), [0, 1]);
    assert_eq!(cloud.tops(&tops([40.0, 4.0]), ONE, None), [1]);
}

#[test]
fn windows_between_and_beyond_the_table() {
    let windows = Windows::table(10.0, 5.0, vec![2.0, 4.0, 3.0]).unwrap();
    for (value, window) in [
        (f64::NEG_INFINITY, 2.0),
        (9.0, 2.0),
        (10.0, 2.0),
        (12.5, 3.0),
        (15.0, 4.0),
        (17.5, 3.5),
        (20.0, 3.0),
        (1e9, 3.0),
        (f64::INFINITY, 3.0),
    ] {
        assert_eq!(windows.at(value), window, "{value}");
    }
    assert_eq!((windows.smallest(), windows.largest()), (2.0, 4.0));
    let one = Windows::fixed(0.1).unwrap();
    assert_eq!([-1.0, 0.0, 0.3, 7.0, f64::NAN].map(|v| one.at(v)), [0.1; 5]);
    // Between two equal ones it is the same, in its last bit too.
    let same = Windows::table(0.0, 1.0, vec![0.1; 9]).unwrap();
    assert!((0..800).all(|i| same.at(f64::from(i) / 97.0) == 0.1));
}

#[test]
fn what_is_no_window() {
    let bad = [0.0, -1.0, f64::INFINITY, f64::NAN];
    for v in bad {
        let same = |e: WindowsError, of: fn(f64) -> WindowsError| {
            assert_eq!(format!("{e:?}"), format!("{:?}", of(v)));
            assert!(e.to_string().ends_with(&format!("not {v}")), "{e}");
        };
        same(Windows::fixed(v).unwrap_err(), WindowsError::Window);
        same(
            Windows::table(0.0, 1.0, vec![1.0, v]).unwrap_err(),
            WindowsError::Window,
        );
        same(
            Windows::table(0.0, v, vec![1.0]).unwrap_err(),
            WindowsError::Step,
        );
    }
    let table = |min, windows| Windows::table(min, 1.0, windows).unwrap_err();
    assert_eq!(table(0.0, vec![]), WindowsError::Empty);
    assert_eq!(
        table(f64::INFINITY, vec![1.0]),
        WindowsError::Min(f64::INFINITY)
    );
}

#[test]
fn places_at_the_ends_of_what_can_be_stored() {
    let (low, high) = (i32::MIN, i32::MAX);
    let corners = [
        (low, low, 5.0),
        (high, high, 6.0),
        (low, high, 7.0),
        (high, low, 8.0),
        (high - 1, low, 5.0),
    ];
    let cloud = Cloud::new(&corners);
    // Windows of all sizes, down to those whose squares are 0 or none.
    for window in [5e-324, 1e-200, 1e-150, 1e-3, 2.0] {
        assert_eq!(cloud.tops(&fixed(window, 0.0), ONE, None), [0, 1, 2, 3, 4]);
    }
    assert_eq!(cloud.tops(&fixed(3.0, 0.0), ONE, None), [0, 1, 2, 3]);
    for window in [1.3e10, 1e160, f64::MAX] {
        assert_eq!(cloud.tops(&fixed(window, 0.0), ONE, None), [3]);
    }
    // Scales whose squares are 0: the same steps have the same tops.
    for size in [1e-160, 1e-200, 1e200, -1.0] {
        let scaling = Scaling::new(size, 0.0).unwrap();
        for (steps, expected) in [(2.0, vec![0, 1, 2, 3, 4]), (3.0, vec![0, 1, 2, 3])] {
            let tops = fixed(steps * size.abs(), 0.0);
            assert_eq!(cloud.tops(&tops, scaling, None), expected, "{size} {steps}");
        }
    }
    assert_eq!(Cloud::default().tops(&fixed(3.0, 0.0), ONE, None), []);
}

#[test]
fn columns_that_do_not_belong_together() {
    let tops = fixed(3.0, 0.0);
    let error = tops
        .of_points([&[1, 2], &[1]], [ONE; 2], None, |_| 1.0)
        .unwrap_err();
    let lengths = index::Error::Lengths {
        expected: 2,
        found: 1,
    };
    assert_eq!(error, Error::Points(lengths));
    let mask = Mask::all(3);
    let error = tops.of_points([&[1, 2], &[1, 2]], [ONE; 2], Some(&mask), |_| 1.0);
    assert!(error.is_err());
}

#[test]
fn it_stops_when_it_is_told() {
    let cloud = random(&mut Random(3), 3000, 300, 1, 1000);
    let run = |after: usize| {
        let asked = AtomicUsize::new(0);
        let found = fixed(20.0, 0.0).of_points_while(
            [&cloud.x, &cloud.y],
            [ONE; 2],
            None,
            |p| cloud.values[p],
            || asked.fetch_add(1, Ordering::Relaxed) < after,
        );
        (found.unwrap(), asked.into_inner())
    };
    let (all, asked) = run(usize::MAX);
    assert_eq!(
        all.unwrap().iter().collect::<Vec<_>>(),
        cloud.tops(&fixed(20.0, 0.0), ONE, None)
    );
    // At every step of the work.
    for after in [0, 1, asked / 4, asked / 2, asked * 3 / 4, asked - 1] {
        let (found, more) = run(after);
        assert_eq!(found, None, "{after} of {asked}");
        assert!(more <= after + 2 * rayon::current_num_threads(), "{more}");
    }
}

const NODATA: f32 = -99_999.0;

fn of_cells(tops: &Tops, values: &[f32], ncols: usize, resolution: f64) -> Vec<usize> {
    let nrows = values.len().checked_div(ncols).unwrap_or(0);
    let cells = Cells::new(values, ncols, nrows, NODATA).unwrap();
    let found = tops.of_cells(&cells, [resolution; 2]).unwrap();
    assert_eq!(found.len(), values.len());
    found.iter().collect()
}

#[test]
fn the_tops_of_cells_are_those_of_their_centres() {
    let mut r = Random(4);
    for round in 0..12 {
        let (ncols, nrows) = (1 + r.below(30) as usize, 1 + r.below(30) as usize);
        let values: Vec<f32> = (0..ncols * nrows)
            .map(|_| match r.below(8) {
                0 => NODATA,
                1 => f32::NAN,
                _ => r.below([4, 1000][round % 2]) as f32 / 10.0,
            })
            .collect();
        // Rows from the north, and each from the west.
        let points = values.iter().enumerate().map(|(cell, &v)| {
            let value = if v == NODATA { f64::NAN } else { f64::from(v) };
            ((cell % ncols) as i32, -((cell / ncols) as i32), value)
        });
        let points = Cloud::new(&points.collect::<Vec<_>>());
        for steps in [1.0, 2.0, 3.0, 5.0, 10.0, 12.0] {
            let expected = points.all_pairs(-200_000.0, None, |_| steps);
            for resolution in [1.0, 0.1, 0.3] {
                let tops = fixed(steps * resolution, -200_000.0);
                assert_eq!(
                    of_cells(&tops, &values, ncols, resolution),
                    expected,
                    "round {round}, {steps} cells of {resolution}"
                );
            }
        }
    }
}

#[test]
fn cells_by_hand() {
    let top = fixed(4.0, 2.0);
    #[rustfmt::skip]
    let values = [
        3.0, 1.0, 1.0, 7.0,
        1.0, 3.0, 1.0, 1.0,
        NODATA, 1.0, 1.0, 7.0,
    ];
    // Of the two at 3 the northern one comes first. Those at 7 are two cells apart, half
    // of the window.
    assert_eq!(of_cells(&top, &values, 4, 1.0), [0, 3, 11]);
    // In smaller cells they are nearer.
    assert_eq!(of_cells(&top, &values, 4, 0.5), [3]);
    assert_eq!(of_cells(&top, &[], 0, 1.0), []);
    assert_eq!(of_cells(&top, &[NODATA; 6], 3, 1.0), []);
    // No data is no value, whatever is asked for.
    assert_eq!(
        of_cells(&fixed(4.0, f64::NEG_INFINITY), &[NODATA; 6], 3, 1.0),
        []
    );
    let cells = Cells::new(&values, 4, 3, NODATA).unwrap();
    for size in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        for size in [[size, 1.0], [1.0, size]] {
            let error = top.of_cells(&cells, size).unwrap_err();
            assert!(matches!(error, Error::Resolution(_)), "{error}");
        }
    }
    // Those at 7 are in one column, those at 3 one apart along both.
    let of = |size| -> Vec<usize> { top.of_cells(&cells, size).unwrap().iter().collect() };
    assert_eq!(of([2.0, 0.9]), [0, 3, 5]);
    assert_eq!(of([0.6, 1.0]), [3, 11]);
}

/// Every point has a higher one near it, and all lie in one window: loops over the
/// points of each window would take 10^10 steps.
#[test]
fn a_slope_in_one_window_is_quick() {
    let n = 100_000;
    let points: Vec<_> = (0..n).map(|i| (i % 100, i / 100, f64::from(i))).collect();
    let cloud = Cloud::new(&points);
    assert_eq!(cloud.tops(&fixed(1e5, 0.0), ONE, None), [n as usize - 1]);
}
