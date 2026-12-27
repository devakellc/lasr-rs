//! The kernels on voxels and cells (FX-17 to FX-22) against plain ones, which
//! look at every pair of points or keep a map of voxels, on random and on nasty
//! clouds; and against what lasR's stages keep, classify and sort
//! (`tests/golden/voxels`, made by `tools/reference/voxels.py`).

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use lasrust_algo::sampling::{self, Choice, Extreme, Order};
use lasrust_algo::{CellError, Coordinates, Mask, isolated, sorting};
use lasrust_core::attribute::Scaling;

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

    fn within(&mut self, low: i32, high: i32) -> i32 {
        low + self.below((high - low) as u64 + 1) as i32
    }
}

#[derive(Clone)]
struct Cloud {
    stored: [Vec<i32>; 3],
    scaling: [Scaling; 3],
}

impl Cloud {
    fn new(points: &[[i32; 3]], scale: f64, offset: [f64; 3]) -> Self {
        Self {
            stored: [0, 1, 2].map(|axis| points.iter().map(|p| p[axis]).collect()),
            scaling: offset.map(|offset| Scaling::new(scale, offset).unwrap()),
        }
    }

    fn coordinates(&self) -> Coordinates<'_> {
        Coordinates::new([0, 1, 2].map(|axis| &*self.stored[axis]), self.scaling)
    }

    fn len(&self) -> usize {
        self.stored[0].len()
    }
}

/// Runs a kernel with 1, 2 and 8 threads, which must agree.
fn on_threads<T: PartialEq + Send + std::fmt::Debug>(run: impl Fn() -> T + Sync) -> T {
    let [one, two, eight] = [1, 2, 8].map(|threads| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        pool.build().unwrap().install(&run)
    });
    assert!(one == two && two == eight, "it depends on the threads");
    one
}

/// The voxel of a coordinate: whole steps of 1/1000 are counted, so that a
/// point on a side is on it.
fn voxel(coordinate: f64, size: f64) -> i64 {
    let of = |v: f64| (v * 1000.0).round() as i64;
    of(coordinate).div_euclid(of(size))
}

fn cell([x, y, _]: [f64; 3], size: f64) -> [i64; 2] {
    [voxel(-y, size), voxel(x, size)]
}

/// The points that stay when `better(new, old)` says which of a cell does.
fn by_map<K: Ord>(
    points: &Mask,
    key: impl Fn(usize) -> K,
    better: impl Fn(usize, usize) -> bool,
) -> Vec<usize> {
    let mut best = BTreeMap::new();
    for point in points.iter() {
        let kept = best.entry(key(point)).or_insert(point);
        if better(point, *kept) {
            *kept = point;
        }
    }
    let mut kept: Vec<usize> = best.into_values().collect();
    kept.sort_unstable();
    kept
}

/// The points of a mask that are not in the other: what a kernel leaves.
fn left(points: &Mask, gone: &Mask) -> Vec<usize> {
    assert!(gone.iter().all(|point| points.contains(point)));
    points
        .iter()
        .filter(|&point| !gone.contains(point))
        .collect()
}

fn near(a: [f64; 3], b: [f64; 3], distance: f64) -> bool {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum::<f64>() < distance * distance
}

/// Small clouds of every kind, each with a size of voxels.
fn clouds() -> Vec<(&'static str, Cloud, f64)> {
    let mut random = Random(7);
    let mut some = |n: usize, top: i32, step: i32| -> Vec<[i32; 3]> {
        let mut one = || random.within(-top / step, top / step) * step;
        (0..n).map(|_| [one(), one(), one()]).collect()
    };
    let origin = [0.0; 3];
    let far = [1e7, -9e6, 1e3];
    let centi = |points: &[[i32; 3]]| Cloud::new(points, 0.01, origin);
    let mut line: Vec<_> = (0..300).map(|i| [i * 90, 0, 0]).collect();
    let row = line.clone();
    line.reverse();
    let mut ends = some(300, 500, 1);
    ends.push([i32::MIN, 0, 0]);
    ends.push([i32::MAX, i32::MIN, i32::MAX]);
    vec![
        ("none", centi(&[]), 1.0),
        ("one", centi(&[[5, -5, 100]]), 1.0),
        ("one place", centi(&[[100, -100, 0]; 200]), 1.0),
        ("a line", centi(&row), 1.0),
        ("a line from its end", centi(&line), 1.0),
        ("dense", centi(&some(300, 150, 1)), 1.0),
        ("thin", centi(&some(600, 1000, 1)), 1.0),
        ("on the sides", centi(&some(300, 300, 50)), 1.0),
        ("sides that f64 misses", centi(&some(300, 30, 10)), 0.1),
        ("far", Cloud::new(&some(300, 2000, 1), 0.001, far), 0.5),
        (
            "far, a voxel a step",
            Cloud::new(&some(300, 3, 1), 0.001, far),
            0.001,
        ),
        (
            "a negative scale",
            Cloud::new(&some(300, 400, 10), -0.01, origin),
            1.0,
        ),
        ("from end to end", centi(&ends), 1.0),
        (
            "flat",
            centi(
                &some(300, 500, 1)
                    .iter()
                    .map(|p| [p[0], p[1], 0])
                    .collect::<Vec<_>>(),
            ),
            1.0,
        ),
    ]
}

/// All, some and none of the points.
fn masks(n: usize) -> [Mask; 3] {
    [
        Mask::all(n),
        Mask::from_fn(n, |i| i % 5 < 3),
        Mask::from_fn(n, |_| false),
    ]
}

const RANDOM: Order = Order::Random(42);

#[test]
fn one_point_of_each_voxel_and_cell() {
    for (name, cloud, size) in clouds() {
        let coordinates = cloud.coordinates();
        let at = |point: usize| coordinates.at(point);
        // Few values, so that many are equal, and some that are no number.
        let value = |i: usize| match i * 7 % 11 {
            0..=5 => f64::NAN,
            6 => f64::NEG_INFINITY,
            7 => f64::INFINITY,
            k => k as f64,
        };
        let values: Vec<f64> = (0..cloud.len()).map(value).collect();
        for points in masks(cloud.len()) {
            for size in [size, 3.0 * size] {
                let in_voxel = |point: usize| at(point).map(|v| voxel(v, size));
                let in_cell = |point: usize| cell(at(point), size);
                let voxels = |order| {
                    let gone = on_threads(|| {
                        sampling::voxels(&coordinates, &points, size, order).unwrap()
                    });
                    left(&points, &gone)
                };
                let pixels = |choice| {
                    let gone = on_threads(|| {
                        sampling::pixels(&coordinates, &points, size, choice).unwrap()
                    });
                    left(&points, &gone)
                };
                let first = by_map(&points, in_voxel, |_, _| false);
                assert_eq!(voxels(Order::Cloud), first, "{name}");
                let mut random: Vec<_> = voxels(RANDOM).into_iter().map(in_voxel).collect();
                random.sort_unstable();
                let mut each: Vec<_> = first.into_iter().map(in_voxel).collect();
                each.sort_unstable();
                assert_eq!(random, each, "{name}");

                let first = by_map(&points, in_cell, |_, _| false);
                assert_eq!(pixels(Choice::First(Order::Cloud)), first, "{name}");
                assert_eq!(pixels(Choice::First(RANDOM)).len(), first.len(), "{name}");
                let missing =
                    |new: usize, old: usize| values[old].is_nan() && !values[new].is_nan();
                let lowest = by_map(&points, in_cell, |new, old| {
                    values[new] < values[old] || missing(new, old)
                });
                assert_eq!(pixels(Choice::Lowest(&values)), lowest, "{name}");
                let highest = by_map(&points, in_cell, |new, old| {
                    values[new] > values[old] || missing(new, old)
                });
                assert_eq!(pixels(Choice::Highest(&values)), highest, "{name}");

                let grid = |keep| {
                    let gone =
                        on_threads(|| sampling::grid(&coordinates, &points, size, keep).unwrap());
                    left(&points, &gone)
                };
                let lowest = by_map(&points, in_cell, |new, old| at(new)[2] < at(old)[2]);
                assert_eq!(grid(Extreme::Lowest), lowest, "{name}");
                let highest = by_map(&points, in_cell, |new, old| at(new)[2] > at(old)[2]);
                assert_eq!(grid(Extreme::Highest), highest, "{name}");
            }
        }
    }
}

/// Those of a cell that are not older than its last by more than the window (FX-36).
#[test]
fn the_latest_points_of_each_cell() {
    for (name, cloud, size) in clouds() {
        let coordinates = cloud.coordinates();
        let value = |i: usize| match i * 7 % 11 {
            0 => f64::NAN,
            1 if i.is_multiple_of(2) => f64::NEG_INFINITY,
            k => 3e8 + 100.0 * k as f64,
        };
        let values: Vec<f64> = (0..cloud.len()).map(value).collect();
        for points in masks(cloud.len()) {
            for window in [50.0, 100.0, 450.0, 1e9] {
                let gone = on_threads(|| {
                    sampling::latest(&coordinates, &points, size, &values, window).unwrap()
                });
                let mut last: BTreeMap<[i64; 2], f64> = BTreeMap::new();
                for point in points.iter().filter(|&point| !values[point].is_nan()) {
                    let of = last.entry(cell(coordinates.at(point), size));
                    let of = of.or_insert(f64::NEG_INFINITY);
                    *of = of.max(values[point]);
                }
                let stays = |&point: &usize| {
                    let last = last.get(&cell(coordinates.at(point), size));
                    values[point].is_nan()
                        || last.is_some_and(|last| {
                            *last == f64::NEG_INFINITY || values[point] >= last - window
                        })
                };
                let expected: Vec<_> = points.iter().filter(stays).collect();
                assert_eq!(left(&points, &gone), expected, "{name} {window}");
            }
        }
    }
}

/// One point after the other, against all that are kept.
fn plain_poisson(coordinates: &Coordinates, order: &[usize], distance: f64) -> Vec<usize> {
    let mut kept: Vec<usize> = Vec::new();
    for &point in order {
        let at = coordinates.at(point);
        if !kept.iter().any(|&k| near(coordinates.at(k), at, distance)) {
            kept.push(point);
        }
    }
    kept.sort_unstable();
    kept
}

#[test]
fn points_that_keep_a_distance() {
    for (name, cloud, size) in clouds() {
        let coordinates = cloud.coordinates();
        for points in masks(cloud.len()) {
            let order: Vec<usize> = points.iter().collect();
            // The last is nearer than two steps of the coordinates are.
            for distance in [size, 2.5 * size, 1e-7] {
                let run = |order| {
                    let gone = on_threads(|| {
                        sampling::poisson(&coordinates, &points, distance, order).unwrap()
                    });
                    left(&points, &gone)
                };
                let plain = plain_poisson(&coordinates, &order, distance);
                assert_eq!(run(Order::Cloud), plain, "{name} {distance}");
                let kept = run(RANDOM);
                let at: Vec<_> = kept.iter().map(|&k| coordinates.at(k)).collect();
                for (i, &a) in at.iter().enumerate() {
                    assert!(!at[..i].iter().any(|&b| near(a, b, distance)), "{name}");
                }
                for point in points.iter().filter(|point| !kept.contains(point)) {
                    let place = coordinates.at(point);
                    assert!(at.iter().any(|&b| near(place, b, distance)), "{name}");
                }
            }
        }
    }
}

/// Many voxels, decided by many threads at once: again and again the same.
#[test]
fn threads_that_race_keep_the_same_points() {
    let mut random = Random(11);
    let points: Vec<[i32; 3]> = (0..12_000)
        .map(|_| [700, 700, 100].map(|top| random.within(0, top)))
        .collect();
    let cloud = Cloud::new(&points, 0.01, [0.0; 3]);
    let coordinates = cloud.coordinates();
    let all = Mask::all(points.len());
    for order in [Order::Cloud, RANDOM] {
        let run = |threads| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
            let pool = pool.build().unwrap();
            pool.install(|| sampling::poisson(&coordinates, &all, 0.3, order).unwrap())
        };
        let one = run(1);
        for _ in 0..4 {
            assert!(run(8) == one);
        }
    }
}

/// `sampling_poisson` goes from point to point on few threads and by voxels on more, and
/// how many of them are free changes the time alone.
fn keeps_the_same_on_any_threads(cloud: &Cloud, distances: &[f64]) {
    let coordinates = cloud.coordinates();
    let n = cloud.len();
    for points in [Mask::all(n), Mask::from_fn(n, |i| i % 3 != 0)] {
        for (&distance, order) in distances
            .iter()
            .flat_map(|d| [Order::Cloud, RANDOM].map(|order| (d, order)))
        {
            let of = || sampling::poisson(&coordinates, &points, distance, order).unwrap();
            let pool = |threads| {
                let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
                pool.build().unwrap()
            };
            let one = pool(1).install(of);
            assert!(one.count() < points.count());
            for threads in [2, 3, 4, 8] {
                let pool = pool(threads);
                assert!(pool.install(of) == one, "{threads} {distance} {order:?}");
                // All workers but one have something else to do.
                let (started, starts) = std::sync::mpsc::channel();
                let ended = std::sync::Barrier::new(threads);
                pool.in_place_scope(|scope| {
                    for _ in 1..threads {
                        let started = started.clone();
                        scope.spawn(|_| {
                            let started = started;
                            started.send(()).unwrap();
                            ended.wait();
                        });
                    }
                    (1..threads).for_each(|_| starts.recv().unwrap());
                    let busy = pool.install(of);
                    ended.wait();
                    assert!(busy == one, "{threads} {distance} {order:?}, busy");
                });
            }
        }
    }
}

#[test]
fn the_threads_and_how_many_are_free_do_not_change_the_points() {
    let mut random = Random(5);
    // Some hundred points in a voxel, many of them at one place, and most of them near
    // the sides.
    let crowded: Vec<[i32; 3]> = (0..20_000)
        .map(|_| [60, 60, 12].map(|top| random.within(0, top) * 10 + random.within(-1, 1)))
        .collect();
    keeps_the_same_on_any_threads(&Cloud::new(&crowded, 0.01, [0.0; 3]), &[0.1, 0.5, 1.0]);
}

/// All points of `Topography.las`, of an uncompressed LAS file.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_threads_do_not_change_the_points() {
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    let las = std::fs::read(Path::new(&data).join("lasr/Topography.las")).unwrap();
    let int = |at: usize| i32::from_le_bytes(las[at..at + 4].try_into().unwrap());
    let float = |at: usize| f64::from_le_bytes(las[at..at + 8].try_into().unwrap());
    let size = usize::from(u16::from_le_bytes([las[105], las[106]]));
    let points: Vec<[i32; 3]> = las[int(96) as usize..]
        .chunks_exact(size)
        .take(int(107) as usize)
        .map(|p| [0, 4, 8].map(|at| i32::from_le_bytes(p[at..at + 4].try_into().unwrap())))
        .collect();
    assert_eq!(points.len(), 73_403);
    let cloud = Cloud::new(&points, float(131), [155, 163, 171].map(float));
    keeps_the_same_on_any_threads(&cloud, &[1.0, 5.0, 20.0]);
}

/// Points of a random order are kept one by one too: the order that a voxel as
/// large as the cloud shows, whose first point is taken away again and again.
#[test]
fn the_random_order_is_one_order() {
    let (_, cloud, _) = clouds().swap_remove(5);
    let coordinates = cloud.coordinates();
    // No voxel is as large: those of points above 0 alone.
    let positive = Mask::from_fn(cloud.len(), |i| coordinates.at(i).iter().all(|&v| v > 0.0));
    let mut rest = positive.clone();
    let mut order = Vec::new();
    while rest.count() > 0 {
        let gone = sampling::voxels(&coordinates, &rest, 1e3, RANDOM).unwrap();
        order.extend(left(&rest, &gone));
        rest = gone;
    }
    assert_eq!(order.len(), positive.count());
    assert!(order.len() > 20 && !order.is_sorted());
    for distance in [0.2, 0.7] {
        let gone = sampling::poisson(&coordinates, &positive, distance, RANDOM).unwrap();
        let plain = plain_poisson(&coordinates, &order, distance);
        assert_eq!(left(&positive, &gone), plain);
    }
    let of = |seed| sampling::voxels(&coordinates, &positive, 0.5, Order::Random(seed)).unwrap();
    assert_eq!(of(1), of(1));
    assert_ne!(of(1), of(2));
}

/// The points kept for a seed are a part of the result of a run: they do not
/// change, and each of X, Y and Z has a say.
#[test]
fn the_random_order_never_changes() {
    let points: Vec<[i32; 3]> = (0..512).map(|i| [i % 8, i / 8 % 8, i / 64]).collect();
    let cloud = Cloud::new(&points, 0.25, [500_000.0, -4_000_000.0, 100.0]);
    let all = Mask::all(points.len());
    let kept = |order| {
        let gone = sampling::voxels(&cloud.coordinates(), &all, 1.0, order).unwrap();
        left(&all, &gone)
    };
    assert_eq!(
        kept(Order::Random(42)),
        [3, 133, 164, 185, 316, 329, 371, 479]
    );
    assert_eq!(
        kept(Order::of_stage(42, 3)),
        [51, 77, 108, 219, 286, 387, 487, 507]
    );
}

/// Where the steps that a rank counts are finer than `f64`, the order is still a
/// random one, and not that of the cloud.
#[test]
fn a_random_order_far_beyond_the_steps_of_a_rank() {
    let points: Vec<[i32; 3]> = (0..4000).map(|i| [i * 100, 0, 0]).collect();
    let cloud = Cloud::new(&points, 0.01, [1e12; 3]);
    let all = Mask::all(points.len());
    let gone = sampling::voxels(&cloud.coordinates(), &all, 10.0, RANDOM).unwrap();
    let kept = left(&all, &gone);
    assert_eq!(kept.len(), 400);
    let first = kept.iter().filter(|&&point| point % 10 == 0).count();
    assert!((15..80).contains(&first), "{first}");
}

/// The points that a first stage kept have no better or worse chance in the
/// next: beside 50 points of which the first stage leaves one, a lone point is
/// kept every other time.
#[test]
fn two_stages_in_a_row_draw_differently() {
    let mut random = Random(17);
    let mut points = Vec::new();
    for voxel in 0..2000 {
        for point in 0..51 {
            let [x, y, z] = [0; 3].map(|_| random.within(1, 98));
            points.push([voxel * 200 + if point == 0 { 100 } else { 0 } + x, y, z]);
        }
    }
    let cloud = Cloud::new(&points, 0.01, [0.0; 3]);
    let coordinates = cloud.coordinates();
    let all = Mask::all(points.len());
    let lone = |second: Order| {
        let gone = sampling::voxels(&coordinates, &all, 1.0, Order::of_stage(1, 1)).unwrap();
        let first = Mask::from_fn(points.len(), |i| !gone.contains(i));
        assert_eq!(first.count(), 4000);
        let gone = sampling::voxels(&coordinates, &first, 2.0, second).unwrap();
        let kept = left(&first, &gone);
        kept.iter().filter(|&&i| i % 51 == 0).count()
    };
    let found = lone(Order::of_stage(1, 2));
    assert!((900..1100).contains(&found), "{found}");
    // The test can tell.
    assert!(lone(Order::of_stage(1, 1)) < 200);
}

/// The scale and offset that a chunk converts its points to (DM-14) do not
/// change which point is kept, where the conversion loses nothing.
#[test]
fn the_random_order_keeps_through_a_conversion_without_loss() {
    let mut random = Random(23);
    let points: Vec<[i32; 3]> = (0..20_000)
        .map(|_| [0; 3].map(|_| random.within(-1500, 1500)))
        .collect();
    // Around these places, in steps of 0.01: the scale, how many steps of it make
    // one, and the offset in steps of 0.01.
    for place in [0i64, 30_000_000, -940_000_000] {
        let of = |scale: f64, steps: i64, offset: i64| {
            let points: Vec<[i32; 3]> = points
                .iter()
                .map(|p| p.map(|v| ((i64::from(v) + place - offset) * steps) as i32))
                .collect();
            Cloud::new(&points, scale, [offset as f64 / 100.0; 3])
        };
        let all = Mask::all(points.len());
        let whole = of(0.01, 1, 0);
        let kept = |cloud: &Cloud| {
            let coordinates = cloud.coordinates();
            sampling::voxels(&coordinates, &all, 1.0, RANDOM).unwrap()
        };
        for cloud in [
            of(0.01, 1, 3),
            of(0.01, 1, place + 7),
            of(-0.01, -1, place - 1),
            of(0.001, 10, place + 3),
            of(0.0001, 100, place),
            of(0.005, 2, place - 13),
            of(0.0025, 4, place + 1),
        ] {
            assert!(kept(&cloud) == kept(&whole), "{:?}", cloud.scaling[0]);
        }
    }
}

/// 0 and -0 are one place, which a source can give as either.
#[test]
fn the_random_order_does_not_see_the_sign_of_0() {
    let points: Vec<[i32; 3]> = (0..200).map(|i| [i % 7, i % 5, 0]).collect();
    let turned: Vec<_> = points.iter().map(|p| p.map(|v| -v)).collect();
    let kept = |points: &[[i32; 3]], scale, offset| {
        let cloud = Cloud::new(points, scale, [offset; 3]);
        let all = Mask::all(points.len());
        sampling::voxels(&cloud.coordinates(), &all, 3.0, RANDOM).unwrap()
    };
    assert_eq!(kept(&points, 1.0, 0.0), kept(&turned, -1.0, -0.0));
}

#[test]
fn the_points_with_few_others_around() {
    for (name, cloud, size) in clouds() {
        let coordinates = cloud.coordinates();
        for points in masks(cloud.len()) {
            let sizes = [size, 2.0 * size, 3.0 * size];
            let key = |point: usize| {
                let at = coordinates.at(point);
                [0, 1, 2].map(|i| voxel(at[i], sizes[i]))
            };
            let mut counts = HashMap::<[i64; 3], u32>::new();
            points
                .iter()
                .for_each(|point| *counts.entry(key(point)).or_default() += 1);
            let around = |point: usize| -> u32 {
                let own = key(point);
                let touches = |other: &[i64; 3]| (0..3).all(|i| (own[i] - other[i]).abs() <= 1);
                let others = counts.iter().filter(|(other, _)| **other != own);
                others
                    .filter(|(other, _)| touches(other))
                    .map(|(_, n)| n)
                    .sum()
            };
            for n in [0, 1, 3, 20] {
                let found =
                    on_threads(|| isolated::isolated(&coordinates, &points, sizes, n).unwrap());
                let plain: Vec<_> = points.iter().filter(|&point| around(point) < n).collect();
                assert_eq!(found.iter().collect::<Vec<_>>(), plain, "{name} {n}");
            }
        }
    }
    assert_eq!(isolated::buffer([1.0, 2.0, 30.0]), 4.0);
}

#[test]
fn the_order_by_cells() {
    for (name, cloud, size) in clouds() {
        let coordinates = cloud.coordinates();
        for size in [size, 4.0 * size] {
            let found = on_threads(|| sorting::by_cells(&coordinates, size).unwrap());
            let mut plain: Vec<u32> = (0..cloud.len() as u32).collect();
            plain.sort_by_key(|&point| cell(coordinates.at(point as usize), size));
            assert_eq!(found, plain, "{name}");
        }
    }
}

/// A point is in the same voxel for each chunk that reads it: with a buffer of
/// a voxel, two chunks together leave what one leaves.
#[test]
fn chunks_that_share_a_seed_agree_on_a_voxel_they_share() {
    let mut random = Random(3);
    let points: Vec<[i32; 3]> = (0..4000)
        .map(|_| [0, 0, 0].map(|_| random.within(-1000, 1000)))
        .collect();
    let cloud = Cloud::new(&points, 0.01, [0.0; 3]);
    let coordinates = cloud.coordinates();
    let all = Mask::all(points.len());
    let edge = 1.3;
    let res = 2.0;
    let west = |i: usize| coordinates.at(i)[0] < edge;
    let chunks = |buffer: f64| {
        [
            Mask::from_fn(points.len(), |i| coordinates.at(i)[0] < edge + buffer),
            Mask::from_fn(points.len(), |i| coordinates.at(i)[0] >= edge - buffer),
        ]
    };
    let z: Vec<f64> = (0..points.len()).map(|i| coordinates.at(i)[2]).collect();
    type Kernel<'a> = &'a dyn Fn(&Mask) -> Mask;
    let kernels: [(Kernel, f64); 5] = [
        (
            &|m| sampling::voxels(&coordinates, m, res, RANDOM).unwrap(),
            res,
        ),
        (
            &|m| sampling::pixels(&coordinates, m, res, Choice::First(RANDOM)).unwrap(),
            res,
        ),
        (
            &|m| sampling::pixels(&coordinates, m, res, Choice::Highest(&z)).unwrap(),
            res,
        ),
        (
            &|m| sampling::grid(&coordinates, m, res, Extreme::Lowest).unwrap(),
            res,
        ),
        (
            &|m| isolated::isolated(&coordinates, m, [res; 3], 100).unwrap(),
            isolated::buffer([res; 3]),
        ),
    ];
    for (i, (kernel, buffer)) in kernels.into_iter().enumerate() {
        let joined = |buffer: f64| {
            let [a, b] = chunks(buffer).map(|chunk| kernel(&chunk));
            Mask::from_fn(points.len(), |i| {
                if west(i) {
                    a.contains(i)
                } else {
                    b.contains(i)
                }
            })
        };
        assert_eq!(joined(buffer), kernel(&all), "{i}");
        // The test can tell.
        assert_ne!(joined(buffer / 4.0), kernel(&all), "{i}");
    }
}

#[test]
fn sizes_that_are_none_are_errors() {
    let cloud = Cloud::new(&[[1, 2, 3], [4, 5, 6]], 0.01, [0.0; 3]);
    let coordinates = cloud.coordinates();
    let all = Mask::all(2);
    let size = |found: Result<Mask, CellError>| {
        let error = found.unwrap_err();
        assert!(matches!(error, CellError::Size { .. }), "{error:?}");
        assert!(error.to_string().contains("above 0"));
    };
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        size(sampling::voxels(&coordinates, &all, bad, RANDOM));
        size(sampling::pixels(
            &coordinates,
            &all,
            bad,
            Choice::First(RANDOM),
        ));
        size(sampling::grid(&coordinates, &all, bad, Extreme::Lowest));
        size(sampling::poisson(&coordinates, &all, bad, RANDOM));
        size(isolated::isolated(&coordinates, &all, [1.0, bad, 1.0], 1));
        assert!(sorting::by_cells(&coordinates, bad).is_err());
    }
    // Their squares are 0 and infinite.
    size(sampling::poisson(&coordinates, &all, 1e-200, RANDOM));
    size(sampling::poisson(&coordinates, &all, 1e200, RANDOM));
    // Any other distance is one.
    for distance in [1e-150, 1e150] {
        let gone = sampling::poisson(&coordinates, &all, distance, Order::Cloud).unwrap();
        assert_eq!(gone.count(), usize::from(distance > 1.0));
    }
    let far = Cloud::new(&[[i32::MAX; 3], [0; 3]], 1e300, [0.0; 3]);
    let far = far.coordinates();
    for order in [Order::Cloud, RANDOM] {
        let error = sampling::poisson(&far, &all, 1.0, order).unwrap_err();
        assert!(matches!(error, CellError::TooFine { .. }), "{error:?}");
        assert!(sampling::voxels(&far, &all, 1.0, order).is_err());
    }
}

/// The value of a key of a stage of a golden file.
fn key<'a>(stage: &'a str, name: &str) -> &'a str {
    let quoted = format!("\"{name}\": ");
    let Some((_, after)) = stage.split_once(&quoted) else {
        panic!("no {name} in {stage}")
    };
    let end = after.find([',', '}']).unwrap();
    after[..end].trim_matches('"')
}

/// The points of the hexadecimal digits of a golden file.
fn bits(digits: &str) -> Vec<usize> {
    let of = |(i, digit): (usize, char)| {
        let digit = digit.to_digit(16).unwrap();
        (0..4)
            .filter(move |bit| digit >> bit & 1 == 1)
            .map(move |bit| 4 * i + bit)
    };
    digits.chars().enumerate().flat_map(of).collect()
}

#[test]
fn what_lasr_keeps() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/voxels");
    let mut stages = 0;
    for name in ["topography", "lines", "far", "row"] {
        let text = std::fs::read_to_string(golden.join(name).with_extension("txt")).unwrap();
        let mut lines = text.lines();
        let numbers: Vec<f64> = lines.next().unwrap()[2..]
            .split(' ')
            .map(|v| v.parse().unwrap())
            .collect();
        let points: Vec<[i32; 5]> = lines
            .clone()
            .map_while(|line| line.strip_prefix("P "))
            .map(|line| {
                let values: Vec<i32> = line.split(' ').map(|v| v.parse().unwrap()).collect();
                values.try_into().unwrap()
            })
            .collect();
        let place: Vec<[i32; 3]> = points.iter().map(|&[x, y, z, ..]| [x, y, z]).collect();
        let cloud = Cloud::new(&place, numbers[0], [numbers[1], numbers[2], numbers[3]]);
        let coordinates = cloud.coordinates();
        let n = points.len();
        let all = Mask::all(n);
        let ground = Mask::from_fn(n, |i| points[i][4] == 2);
        let mut results = lines.skip(n);
        while let (Some(stage), Some(result)) = (results.next(), results.next()) {
            stages += 1;
            let algorithm = key(stage, "algoname");
            let number = |name: &str| key(stage, name).parse::<f64>().unwrap();
            let filtered = stage.contains("Classification == 2");
            let points_in = if filtered { &ground } else { &all };
            let order = match stage.contains("\"shuffle_size\": 0") {
                true => Order::Cloud,
                false => RANDOM,
            };
            let values = |name: &str| -> Vec<f64> {
                match name {
                    "Intensity" => points.iter().map(|p| f64::from(p[3])).collect(),
                    _ => (0..n).map(|i| coordinates.at(i)[2]).collect(),
                }
            };
            let gone = match algorithm {
                "sampling_voxel" => sampling::voxels(&coordinates, points_in, number("res"), order),
                "sampling_pixel" => {
                    let values = values(key(stage, "use_attribute"));
                    let choice = match key(stage, "method") {
                        "min" => Choice::Lowest(&values),
                        "max" => Choice::Highest(&values),
                        _ => Choice::First(order),
                    };
                    sampling::pixels(&coordinates, points_in, number("res"), choice)
                }
                "sampling_poisson" => {
                    sampling::poisson(&coordinates, points_in, number("distance"), order)
                }
                "filter_grid" => {
                    let keep = match key(stage, "operator") {
                        "min" => Extreme::Lowest,
                        _ => Extreme::Highest,
                    };
                    let gone =
                        sampling::grid(&coordinates, points_in, number("res"), keep).unwrap();
                    // What the caller does: the points that the filter leaves
                    // out go too (FX-19).
                    Ok(Mask::from_fn(n, |i| {
                        gone.contains(i) || !points_in.contains(i)
                    }))
                }
                "classify_with_ivf" => {
                    let sizes = ["res_x", "res_y", "res_z"].map(number);
                    let few =
                        isolated::isolated(&coordinates, points_in, sizes, number("n") as u32);
                    Ok(Mask::from_fn(n, |i| !few.as_ref().unwrap().contains(i)))
                }
                "sort" => {
                    let order = sorting::by_cells(&coordinates, sorting::CELL).unwrap();
                    let order: Vec<String> = order.iter().map(u32::to_string).collect();
                    assert_eq!(result[2..], order.join(" "), "{name} {stage}");
                    continue;
                }
                _ => panic!("{stage}"),
            };
            let kept = left(&all, &gone.unwrap());
            match result.split_at(2) {
                ("K ", digits) => assert_eq!(kept, bits(digits), "{name} {stage}"),
                ("N ", count) => {
                    let count: usize = count.parse().unwrap();
                    // As many voxels, but only about as many that keep a
                    // distance.
                    let apart = if algorithm == "sampling_poisson" {
                        5 + count / 25
                    } else {
                        0
                    };
                    assert!(
                        kept.len().abs_diff(count) <= apart,
                        "{name} {stage}: {}",
                        kept.len()
                    );
                }
                _ => panic!("{result}"),
            }
        }
    }
    assert_eq!(stages, 4 * 39);
}
