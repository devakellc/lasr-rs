//! The memory that indexes and the kernels on them take, against what they say
//! beforehand (EN-13, SX-5), counted by the allocator of this program. It is that
//! of `fuzz/src/meter.rs`, and counts a block that is resized as the old one and
//! the new together. One test only: another would allocate meanwhile.

#![cfg(not(miri))]

use std::hint::black_box;
use std::num::NonZeroUsize;

use lasrust_algo::cells::Cells;
use lasrust_algo::delaunay::Delaunay;
use lasrust_algo::index::{Groups, KdTree, Partition, Points};
use lasrust_algo::shape::{self, Near, shapes};
use lasrust_algo::tops::{Tops, Windows};
use lasrust_algo::{crowns, ipf, sor, tops};
use lasrust_core::{Cell, Scaling};
use peak_alloc::PeakAlloc;

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

/// Beyond what is counted by the points: jobs of rayon, small lists.
const SMALL: u64 = 16 << 10;

/// Builds something that says it takes `said` bytes at most, and takes most of them.
fn check<T>(what: &str, said: u64, build: impl FnOnce() -> T) {
    check_from(what, said / 10 * 9, said, build);
}

/// Builds something that takes at least `least` of the bytes that it says.
fn check_from<T>(what: &str, least: u64, said: u64, build: impl FnOnce() -> T) {
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();
    drop(black_box(build()));
    let taken = (ALLOCATOR.peak_usage() - before) as u64;
    println!("{what}: {taken} bytes of {said}");
    assert!(taken <= said + SMALL, "{what}: {taken} of {said}");
    assert!(taken + SMALL >= least, "{what}: {taken} of {said}");
}

const POINTS: usize = 50_000;
const THREADS: usize = 4;

#[test]
fn the_work_takes_the_memory_that_it_says() {
    let column = |factor: u32| -> Vec<i32> {
        let values = (0..POINTS as u32).map(|i| (i.wrapping_mul(factor) >> 8) as i32);
        values.collect()
    };
    let c = [2_654_435_769, 1_779_033_703, 3_144_134_277].map(column);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS);
    pool.build().unwrap().install(|| {
        // The threads are there before the measurement.
        rayon::broadcast(|_| ());
        let space = Points::new([&c[0], &c[1], &c[2]], [Scaling::IDENTITY; 3], None).unwrap();
        let plane = Points::new([&c[0], &c[1]], [Scaling::IDENTITY; 2], None).unwrap();
        check("tree", KdTree::<3>::bytes(POINTS), || KdTree::new(&space));
        // More neighbours than are looked for, while the search goes on.
        let tree = KdTree::<3>::new(&space);
        let said = KdTree::<3>::bytes_to_search(POINTS, 3000);
        check("search", said, || {
            let mut found = Vec::new();
            tree.k_nearest(&tree.at_stored([0; 3]), 3000, &mut found);
            found
        });
        check("partition", Partition::bytes_to_build(POINTS), || {
            Partition::new(&plane)
        });
        // A key for each point, the most there can be.
        let spread = |i: usize| Some((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        check("groups", Groups::bytes_to_build(POINTS), || {
            Groups::new(POINTS, spread)
        });
        // The mask of the result is beside what they say.
        let mask = POINTS.div_ceil(8) as u64;
        let said = sor::bytes(POINTS, POINTS, 8, THREADS);
        check("sor", said, || sor::outliers(&space, 8, 6.0));
        check("ipf", ipf::bytes(POINTS, POINTS), || {
            ipf::isolated(&space, 1.0, 6).unwrap()
        });
        let ten = NonZeroUsize::new(10).unwrap();
        for near in [
            Near::Nearest(ten),
            Near::NearestWithin(ten, 1e9),
            Near::Within(1.0),
        ] {
            let buffers = THREADS as u64 * shape::bytes_of_thread(POINTS, near);
            let said = shape::bytes(POINTS, POINTS, 80) + buffers;
            check("shapes", said, || {
                shapes(&space, near, |around| [around.shape.eigensum(); 10]).unwrap()
            });
        }
        let highest = |points: usize, window| {
            let tops = Tops {
                min_height: 0.0,
                windows: Windows::fixed(window).unwrap(),
            };
            let height = move |p: usize| if p < points { p as f64 } else { -1.0 };
            tops.of_points([&c[0], &c[1]], [Scaling::IDENTITY; 2], None, height)
        };
        for (points, window) in [(POINTS, 100.0), (1500, 100.0)] {
            let said = tops::bytes(POINTS, points);
            check("tops", said, || highest(points, window).unwrap());
        }
        // Where few points are left few others are kept for them: a tenth is far more.
        let said = tops::bytes(POINTS, POINTS) / 10;
        check_from("tops, few left", 0, said, || highest(POINTS, 1e6).unwrap());

        // The outline of a triangulation, for borders of every kind.
        let columns = [&c[0][..], &c[1], &c[2]];
        let d = Delaunay::new(columns, [Scaling::IDENTITY; 3], None, &|| false);
        let d = d.unwrap().unwrap();
        let outline = |what: &str, is_kept: &dyn Fn(u32) -> bool| {
            let sides = d.border(is_kept).count() as u64;
            let before = ALLOCATOR.current_usage();
            ALLOCATOR.reset_peak_usage();
            drop(black_box(d.outline(is_kept)));
            let taken = (ALLOCATOR.peak_usage() - before) as u64;
            println!("outline, {what}: {} bytes a side of {sides}", taken / sides);
            assert!(taken <= Delaunay::outline_bytes(sides) + SMALL, "{what}");
        };
        for share in 1..10 {
            let is_kept = |t: u32| t.wrapping_mul(2_654_435_769) >> 8 < (1 << 24) / 10 * share;
            outline("at random", &is_kept);
        }
        // Every triangle a part of its own; and a tree of triangles, one long ring.
        for (what, beside) in [("alone", 0), ("a tree", 1)] {
            let mut is_kept = vec![false; d.len()];
            let mut next = std::collections::VecDeque::from([0]);
            let mut is_seen = vec![false; d.len()];
            while let Some(t) = next.pop_front() {
                let beyond = || d.neighbours(t).into_iter().flatten();
                let kept = beyond().filter(|&n| is_kept[n as usize]).count();
                is_kept[t as usize] = kept == beside || t == 0;
                if is_kept[t as usize] || beside == 0 {
                    for n in beyond() {
                        if !std::mem::replace(&mut is_seen[n as usize], true) {
                            next.push_back(n);
                        }
                    }
                }
            }
            outline(what, &|t| is_kept[t as usize]);
        }
        // All sides in one ring, and lists that have just grown: a bowl, whose points are
        // all on the hull. No other border took more a side.
        let mut most = 0;
        for points in 880..920 {
            let x: Vec<i32> = (-points / 2..points - points / 2).collect();
            let y: Vec<i32> = x.iter().map(|x| x * x).collect();
            let columns = [&x[..], &y, &vec![0; x.len()]];
            let d = Delaunay::new(columns, [Scaling::IDENTITY; 3], None, &|| false);
            let d = d.unwrap().unwrap();
            let sides = d.border(|_| true).count() as u64;
            assert_eq!(sides, x.len() as u64);
            let before = ALLOCATOR.current_usage();
            ALLOCATOR.reset_peak_usage();
            drop(black_box(d.outline(|_| true)));
            let taken = (ALLOCATOR.peak_usage() - before) as u64;
            assert!(taken <= Delaunay::outline_bytes(sides), "{points}: {taken}");
            most = most.max(taken / sides);
        }
        println!("outline, a bowl: {most} bytes a side");
        assert!(most >= Delaunay::outline_bytes(1) / 10 * 7, "{most}");

        // Few points that count, in a large cloud: the results of all are there.
        let few = 1500;
        let some = lasrust_algo::Mask::from_fn(POINTS, |point| point < few);
        let axes = [&c[0][..], &c[1], &c[2]];
        let some = Points::new(axes, [Scaling::IDENTITY; 3], Some(&some)).unwrap();
        for k in [8, 500, usize::MAX] {
            let said = mask + sor::bytes(POINTS, few, k, THREADS);
            check("sor of few", said, || sor::outliers(&some, k, 6.0));
        }
        let said = mask + ipf::bytes(POINTS, few);
        check("ipf of few", said, || ipf::isolated(&some, 1.0, 6).unwrap());
    });

    // A crown over a raster, most of whose cells keep a neighbour that is too low, so that
    // its border grows to them; and as many seeds as cells, each in its own or all in one.
    const SIDE: usize = 300;
    let low = |i: usize| (i % SIDE) % 3 == 1 && i / SIDE != 0;
    let heights: Vec<f32> = (0..SIDE * SIDE)
        .map(|i| if low(i) { 5.0 } else { 30.0 })
        .collect();
    let cells = Cells::new(&heights, SIDE, SIDE, -9999.0).unwrap();
    let centres: Vec<f64> = (0..SIDE).map(|i| i as f64).collect();
    let parameters = crowns::Parameters {
        max_cr: 1e6,
        ..crowns::Parameters::default()
    };
    let seed = |i: usize, height: usize| crowns::Seed {
        x: (i % SIDE) as f64,
        y: (i / SIDE) as f64,
        height: 30.0 + height as f64 * 1e-9,
        cell: Some(Cell {
            row: (i / SIDE) as u32,
            col: (i % SIDE) as u32,
        }),
    };
    let everywhere: Vec<_> = (0..SIDE * SIDE).map(|i| seed(i, 0)).collect();
    let in_one: Vec<_> = (0..SIDE * SIDE).map(|i| seed(0, i)).collect();
    for (what, seeds) in [
        ("one crown", &everywhere[..1]),
        ("crowns of one cell", &everywhere),
        ("crowns in one cell", &in_one),
    ] {
        let said = crowns::bytes(SIDE * SIDE, seeds.len());
        check_from(what, said / 7, said, || {
            let grown = crowns::grow(&cells, [&centres; 2], seeds, &parameters, &|| false);
            grown.unwrap()
        });
    }
}
