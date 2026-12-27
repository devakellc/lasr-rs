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
    let falls = Windows::table(10.0, 5.0, vec![1.0, 6.0, 3.0]).unwrap();
    let found = [0.0, 10.0, 12.5, 15.0, 17.5, 20.0, 99.0].map(|v| falls.smallest_from(v));
    assert_eq!(found, [1.0, 1.0, 3.0, 3.0, 3.0, 3.0, 3.0]);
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

/// The heights that are asked for, of points of `values` on a square of `side` steps.
fn asked(tops: &Tops, side: i32, scaling: Scaling, value: impl Fn(i32, i32) -> f64) -> f64 {
    // From north to south, and so the first are the last that a search comes to.
    let points = (0..side).flat_map(|row| (0..side).map(move |col| (col, side - row)));
    let points: Vec<_> = points.map(|(x, y)| (x, y, value(x, y))).collect();
    let cloud = Cloud::new(&points);
    let asked = AtomicUsize::new(0);
    let value = |point: usize| {
        asked.fetch_add(1, Ordering::Relaxed);
        cloud.values[point]
    };
    let columns = [&cloud.x[..], &cloud.y];
    // On one thread, as those that meet at a cell ask again.
    let found = POOLS[0].install(|| tops.of_points(columns, [scaling; 2], None, value));
    assert!(found.unwrap().count() > 0);
    asked.into_inner() as f64 / cloud.len() as f64
}

/// The work grows with the points and not with their square, whatever the windows.
#[test]
fn no_table_of_windows_and_no_order_makes_it_slow() {
    let of = |windows: Vec<f64>| Tops {
        min_height: 0.0,
        windows: Windows::table(0.0, 1.0, windows).unwrap(),
    };
    // Level ground whose window is far above the smallest, and slopes of every direction.
    let wide = of(vec![0.01, 1000.0]);
    // Every size of windows at once.
    let all = of((0..18).map(|i| 0.01 * f64::from(1 << i)).collect());
    let step = Scaling::new(0.25, 0.0).unwrap();
    let side = 100;
    let mut most = [0.0_f64; 2];
    for (tops, most) in [&wide, &all].into_iter().zip(&mut most) {
        let across = f64::from(side) / 17.0;
        let values: [&dyn Fn(i32, i32) -> f64; 7] = [
            &|_, _| 1.0,
            &|_, _| 0.1,
            &|_, y| f64::from(y) / across,
            &|_, y| 17.0 - f64::from(y) / across,
            &|x, _| f64::from(x) / across,
            &|x, y| f64::from(x + y) / across / 2.0,
            &|x, y| f64::from((x * 7919 + y * 104_729) % 1000) / 60.0,
        ];
        for value in values {
            let asked = asked(tops, side, step, value);
            *most = most.max(asked);
        }
    }
    // 13 and 33 when this was written, where a search through all is 10,000.
    assert!(most.iter().all(|&most| most < 60.0), "{most:?}");
}

/// Two groups far apart have more cells than points, and each of these its own highest.
#[test]
fn points_in_few_of_many_cells_are_not_slow() {
    let points: Vec<_> = (0..10_000)
        .map(|i| {
            let far = i % 2 * 2_000_000_000 - 1_000_000_000;
            (i / 2 % 71 + far, i / 142 + far, f64::from(i))
        })
        .collect();
    let cloud = Cloud::new(&points);
    let asked = AtomicUsize::new(0);
    let value = |point: usize| {
        asked.fetch_add(1, Ordering::Relaxed);
        cloud.values[point]
    };
    let tops = fixed(100.0, 0.0);
    let columns = [&cloud.x[..], &cloud.y];
    let found = POOLS[0].install(|| tops.of_points(columns, [ONE; 2], None, value));
    let found: Vec<usize> = found.unwrap().iter().collect();
    assert_eq!(found, cloud.all_pairs(0.0, None, |_| 100.0));
    let asked = asked.into_inner() / cloud.len();
    assert!(asked < 60, "{asked}");
}

/// Whether all cells have a place or only those with a point, each knows its highest, of
/// equal ones the first.
#[test]
fn each_cell_has_its_highest() {
    let mut r = Random(12);
    for round in 0..20 {
        let cloud = random(&mut r, 500, 60, 1, [3, 10_000][round % 2]);
        let windows = Windows::fixed(1.0).unwrap();
        let search = Search {
            columns: [&cloud.x, &cloud.y],
            sizes: [1.0; 2],
            value: |point: usize| cloud.values[point],
            windows: &windows,
            go_on: || true,
            stopped: AtomicBool::new(false),
        };
        let grid = Grid {
            min: [-30; 2],
            sides: [7, 5],
            shape: [9, 12],
        };
        let points: Vec<u32> = (0..500)
            .filter(|&point| !cloud.values[point as usize].is_nan())
            .collect();
        for count in [500, 1] {
            let runs = points.par_chunks(40).map(|run| run.iter().copied());
            let highest = Highest::new(&search, grid, count, runs);
            assert_eq!(matches!(highest.of, Of::All(_)), count == 500);
            let mut all = Vec::new();
            for row in 0..12 {
                for col in 0..9 {
                    let of = |point: &u32| grid.cell(search.at(*point)) == [col, row];
                    let value = |point: u32| cloud.values[point as usize];
                    let expected = points.iter().copied().filter(of).reduce(|a, b| {
                        // The later one only when it is higher.
                        if value(b) > value(a) { b } else { a }
                    });
                    let found: Vec<u32> = highest.of_row(row, (col, col)).collect();
                    assert_eq!(found, Vec::from_iter(expected));
                    all.extend(expected);
                }
            }
            let row: Vec<u32> = highest.of_row(3, (2, 6)).collect();
            let cells = |&point: &u32| {
                let [col, row] = grid.cell(search.at(point));
                row == 3 && (2..=6).contains(&col)
            };
            assert_eq!(row, all.iter().copied().filter(cells).collect::<Vec<_>>());
            assert_eq!(highest.points(), all);
        }
    }
}

#[test]
fn the_cells_of_all_levels_fit_in_each_other_and_in_the_windows() {
    let ends = [i32::MIN, i32::MAX];
    for (bounds, sizes, windows) in [
        ([ends; 2], [0.01, 0.01], [0.001, 1e300]),
        ([[0, 40_000]; 2], [0.01, 0.007], [0.5, 80.0]),
        ([[-5, 900], ends], [10.0, 0.001], [0.02, 1e9]),
        ([ends; 2], [1e-9, 1e300], [1e-300, 1e305]),
        ([[3, 3]; 2], [1.0, 1.0], [1.0, 1e6]),
    ] {
        let windows = Windows::table(0.0, 1.0, windows.to_vec()).unwrap();
        let levels = Levels::new(bounds, sizes, &windows);
        assert!(levels.grids.len() <= 65, "{}", levels.grids.len());
        for pair in levels.grids.windows(2) {
            let twice = |i: usize| [1, 2].contains(&(pair[1].sides[i] / pair[0].sides[i]));
            assert!(twice(0) && twice(1) && pair[0] != pair[1], "{pair:?}");
        }
        let mut side = levels.side;
        for &grid in &levels.doublings {
            let Grid { sides, shape, .. } = levels.grids[usize::from(grid)];
            for axis in [0, 1] {
                let own = sides[axis] as f64 * sizes[axis];
                assert!(own <= side || sides[axis] == 1, "{own} {side}");
                assert!(own > side / 4.0 || shape[axis] == 1, "{own} {side}");
            }
            side *= 2.0;
        }
        let last = levels.grids.last().unwrap();
        let largest = Levels::side(windows.largest());
        assert!(last.shape == [1, 1] || side > largest);
    }
}

/// Every window that is searched and every run of points asks first.
#[test]
fn it_asks_before_all_that_takes_time() {
    // All are tops, and each is searched for.
    let points: Vec<_> = (0..1000).map(|i| (i % 40 * 9, i / 40 * 9, 1.0)).collect();
    let cloud = Cloud::new(&points);
    let (asked, values) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let run = |most: usize| {
        asked.store(0, Ordering::Relaxed);
        values.store(0, Ordering::Relaxed);
        let value = |point: usize| {
            values.fetch_add(1, Ordering::Relaxed);
            cloud.values[point]
        };
        let go_on = || asked.fetch_add(1, Ordering::Relaxed) < most;
        let tops = fixed(8.0, 0.0);
        let columns = [&cloud.x[..], &cloud.y];
        let found =
            POOLS[0].install(|| tops.of_points_while(columns, [ONE; 2], None, value, go_on));
        let found = found.unwrap().map(|found| found.count());
        (
            found,
            asked.load(Ordering::Relaxed),
            values.load(Ordering::Relaxed),
        )
    };
    let (found, all, _) = run(usize::MAX);
    assert_eq!(found, Some(1000));
    assert!(all > 1000, "{all}");
    // Told so at once, it looks at no point, and later at no more than a run of them.
    assert_eq!(run(0), (None, 1, 0));
    let mut before = 0;
    for most in (1..60).chain((60..all).step_by(20)) {
        let (found, _, values) = run(most);
        assert_eq!(found, None);
        assert!(values <= before + 9 * BLOCK, "{most}: {before}, {values}");
        before = values;
    }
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

/// Of the points that wait for the search none is dropped that can exclude one of the
/// points that are left.
#[test]
fn what_cannot_exclude_a_point_that_is_left_is_dropped() {
    let mut r = Random(11);
    for round in 0..24 {
        let n = [3000, 700, 5000][round % 3];
        let spread = [100, 900, 20_000, 200][round % 4];
        let mut cloud = random(
            &mut r,
            n,
            spread,
            [1, 7][round % 2],
            [1000, 3, 100_000][round % 3],
        );
        if round % 6 == 5 {
            // As far away as can be, so that the cells are wide.
            cloud.x[..4].copy_from_slice(&[i32::MIN, i32::MAX, i32::MIN, i32::MAX]);
            cloud.y[..4].copy_from_slice(&[i32::MIN, i32::MAX, i32::MAX, i32::MIN]);
        }
        let windows = match round % 5 {
            0 => Windows::table(0.0, 50.0, vec![4.0, 30.0, 11.0]).unwrap(),
            i => Windows::fixed([3.0, 12.0, 60.0, 1e12][i - 1]).unwrap(),
        };
        let search = Search {
            columns: [&cloud.x, &cloud.y],
            sizes: [1.0; 2],
            value: |p: usize| cloud.values[p],
            windows: &windows,
            go_on: || true,
            stopped: AtomicBool::new(false),
        };
        let all = Mask::from_fn(n, |p| cloud.values[p] >= 0.0);
        let mut left = all.clone();
        search.thin(&all, &mut left);
        let mut high = all.clone();
        search.near(&left, &mut high);
        for p in left.iter() {
            assert!(high.contains(p), "round {round}: {p} is left");
            let value = cloud.values[p];
            let limit = (windows.at(value) / 2.0).powi(2);
            for q in all.iter().filter(|&q| !high.contains(q)) {
                let along = [&cloud.x, &cloud.y].map(|c| f64::from(c[p]) - f64::from(c[q]));
                let is_near = along[0] * along[0] + along[1] * along[1] < limit;
                let excludes = search.excludes(q as u32, p as u32, value);
                assert!(!(is_near && excludes), "round {round}: {q} excludes {p}");
            }
        }
        let tops = Tops {
            min_height: 0.0,
            windows: windows.clone(),
        };
        let expected = cloud.all_pairs(0.0, None, |v| windows.at(v));
        assert_eq!(cloud.tops(&tops, ONE, None), expected, "round {round}");
    }
}

/// The same whatever points are left, so that also those count that the cells of the
/// tops would have excluded: values on both sides of 0 and the two zeros, windows of
/// several sizes, and axes with other scales. The cells are as narrow as they may be,
/// since thousands of points lie at one place.
#[test]
fn all_that_can_exclude_any_point_is_kept() {
    let mut r = Random(13);
    let scales = [[1.0, 1.0], [0.01, 0.1], [0.1, 0.01], [0.5, 1.0]];
    for round in 0..240 {
        let sizes = scales[round % 4];
        let mut points: Vec<_> = (0..60)
            .map(|_| {
                let [x, y] = sizes.map(|size| r.below((120.0 / size) as u64) as i32);
                let value = [-0.0, 0.0, r.below(9) as f64 - 4.0][r.below(3) as usize];
                (x, y, value)
            })
            .collect();
        points.extend([(0, 0, -5000.0); 6000]);
        let cloud = Cloud::new(&points);
        let windows = match round % 3 {
            0 => Windows::fixed(40.0).unwrap(),
            1 => Windows::fixed(23.0).unwrap(),
            _ => Windows::table(-4.0, 4.0, vec![10.0, 50.0]).unwrap(),
        };
        let search = Search {
            columns: [&cloud.x, &cloud.y],
            sizes,
            value: |p: usize| cloud.values[p],
            windows: &windows,
            go_on: || true,
            stopped: AtomicBool::new(false),
        };
        let of = 1 + round % 5;
        let left = Mask::from_fn(cloud.len(), |p| p < of);
        let mut high = Mask::all(cloud.len());
        search.near(&left, &mut high);
        assert!(high.count() <= 60, "round {round}: the low points are kept");
        for (p, q) in (0..of).flat_map(|p| (0..60).map(move |q| (p, q))) {
            let limit = (windows.at(cloud.values[p]) / 2.0).powi(2);
            let x = f64::from(cloud.x[p] - cloud.x[q]) * sizes[0];
            let y = f64::from(cloud.y[p] - cloud.y[q]) * sizes[1];
            if x * x + y * y < limit && cloud.values[q] >= cloud.values[p] {
                assert!(high.contains(q), "round {round}: {q} can exclude {p}");
            }
        }
    }
}

#[test]
fn few_points_wait_for_the_search_of_a_dense_cloud() {
    let cloud = random(&mut Random(12), 5000, 200, 1, 100_000);
    let windows = Windows::fixed(40.0).unwrap();
    let search = Search {
        columns: [&cloud.x, &cloud.y],
        sizes: [1.0; 2],
        value: |p: usize| cloud.values[p],
        windows: &windows,
        go_on: || true,
        stopped: AtomicBool::new(false),
    };
    let mut high = Mask::from_fn(cloud.len(), |p| cloud.values[p] >= 0.0);
    let (all, mut left) = (high.count(), high.clone());
    search.thin(&high, &mut left);
    search.near(&left, &mut high);
    assert!(high.count() < all / 5, "{} of {all}", high.count());
}

/// A point beside the box of those that are left can still exclude one of them. Here
/// the second does so with the third. It is itself in the window of the first, the highest
/// of its cell, which is too far from the third.
#[test]
fn a_point_beside_all_that_are_left_still_counts() {
    let points = [(1, 2, 12.0), (0, 0, 11.0), (3, -3, 10.0)];
    // On each side, and with the lines between the cells at every place.
    for turn in 0..8 {
        for (along, up) in (0..324).map(|i| (i % 18, i / 18)) {
            let turned = points.map(|(x, y, value)| {
                let (x, y) = if turn & 1 == 0 { (x, y) } else { (y, x) };
                let of = |v: i32, bit: i32| if turn & bit == 0 { v } else { -v };
                (of(x, 2), of(y, 4), value)
            });
            // Low, and as far from the others as the one cell of so few is wide, about 80.
            let low = [(-63 - along, -63 - up, 0.0)];
            let cloud = Cloud::new(&[&turned[..], &low].concat());
            let tops = cloud.tops(&fixed(10.0, 0.0), ONE, None);
            assert_eq!(tops, [0, 3], "turn {turn}, {along}, {up}");
        }
    }
    assert_eq!(Cloud::new(&points).tops(&fixed(10.0, 0.0), ONE, None), [0]);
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
