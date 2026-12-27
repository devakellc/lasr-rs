//! That a surface holds no more than `Surface::memory` says (AL-9, EN-13), counted by the
//! allocator of this program. One test only: another would allocate meanwhile.

#![cfg(not(miri))]

use lasrust_algo::spikefree::{Parameters, Surface};
use lasrust_core::Scaling;
use peak_alloc::PeakAlloc;

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

/// Points on almost flat ground, so many centimetres apart: none freezes a triangle, and
/// each becomes a vertex.
fn cloud(side: i32, apart: i32) -> [Vec<i32>; 3] {
    let mut seed = 0x9E37_79B9_u32;
    let mut noise = |most: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % most as u32) as i32
    };
    let mut columns = [const { Vec::new() }; 3];
    for p in 0..side * side {
        let [x, y] = [p % side, p / side].map(|at| at * apart + noise(apart / 2));
        for (column, v) in columns.iter_mut().zip([x, y, noise(10)]) {
            column.push(v);
        }
    }
    columns
}

/// Points in a row, and one that is lower beside its end, which goes in last and sees all
/// others: a side is turned for each of them at once.
fn row(points: i32) -> [Vec<i32>; 3] {
    let mut columns = [
        (0..points).collect(),
        vec![0; points as usize],
        vec![100; points as usize],
    ];
    for (column, v) in columns.iter_mut().zip([points, 100, 0]) {
        column.push(v);
    }
    columns
}

/// The most bytes held at once, beside the columns, and those that were said.
fn held(columns: &[Vec<i32>; 3], freeze_distance: f64) -> [u64; 2] {
    let parameters = Parameters {
        freeze_distance,
        height_buffer: 0.5,
    };
    let [x, y, z] = columns;
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 3];
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();
    let made = Surface::new([x, y, z], scaling, None, None, parameters, &|| false);
    let most = (ALLOCATOR.peak_usage() - before) as u64;
    assert_eq!(made.unwrap().refused(), 0);
    let side = |column: &[i32]| {
        let (least, most) = (column.iter().min().unwrap(), column.iter().max().unwrap());
        f64::from(most - least) * 0.01
    };
    let sides = [side(x), side(y)];
    [most, Surface::memory(x.len() as u64, sides, &parameters)]
}

#[test]
fn it_holds_no_more_than_it_says() {
    // A thread of rayon takes about 4 KB when it first looks for work, whenever that is. So
    // there are few, all of them there and asked before the measurement.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4);
    pool.build().unwrap().install(|| {
        rayon::broadcast(|_| ());
        held(&cloud(20, 10), 0.5);
        check();
    });
}

fn check() {
    // Just beyond a power of two, where a list has doubled.
    let rows = [16_500, 132_000];
    for &points in &rows[..if cfg!(debug_assertions) { 1 } else { 2 }] {
        let [most, said] = held(&row(points), 0.5);
        println!("{points} in a row: {most} of {said}");
        assert!(most <= said, "{points} in a row: {most} of {said}");
    }
    // Without optimization there is time for a part of it.
    let sides = if cfg!(debug_assertions) {
        [3, 60]
    } else {
        [30, 300]
    };
    for side in sides {
        // Many to a square metre, and each in a square of its own.
        for apart in [5, 100, 1500] {
            let cloud = cloud(side, apart);
            for distance in [0.0, 0.01, 0.5, 3.0] {
                let [most, said] = held(&cloud, distance);
                let of = format!("{side}², {apart} cm, freezes at {distance}: {most} of {said}");
                println!("{of}");
                assert!(most <= said, "{of}");
                assert!(side < 60 || most > said / 2, "{of}");
            }
        }
    }
}
