//! That `classify_with_ptd` holds no more than `ptd::memory` says (AL-10, EN-13), counted
//! by the allocator of this program. One test only: another would allocate meanwhile.

#![cfg(not(miri))]

use lasrust_algo::ptd::{Parameters, classify, memory};
use lasrust_core::{BoundingBox, Scaling};
use peak_alloc::PeakAlloc;

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

/// Points on a slope with a little noise, 0.5 m apart, each alone in its cell.
fn cloud(side: i32) -> [Vec<i32>; 3] {
    let mut seed = 0x9E37_79B9_u32;
    let mut noise = |most: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % most) as i32
    };
    let mut columns = [const { Vec::new() }; 3];
    for p in 0..side * side {
        let (x, y) = (p % side * 50 + noise(20), p / side * 50 + noise(20));
        for (column, v) in columns.iter_mut().zip([x, y, x / 10 + noise(30)]) {
            column.push(v);
        }
    }
    columns
}

/// The most bytes held at once, beside the columns, and those that were said.
fn held(columns: &[Vec<i32>; 3], res: f64, buffer: f64) -> [u64; 2] {
    let parameters = Parameters {
        distance: 100.0,
        angle: 90.0,
        res,
        spacing: 0.2,
        buffer,
        ..Parameters::default()
    };
    let [x, y, z] = columns;
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 3];
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();
    let classes = classify([x, y, z], scaling, None, &parameters, &|| false);
    let most = (ALLOCATOR.peak_usage() - before) as u64;
    let classes = classes.unwrap();
    let vertices = classes.ground.len() + classes.outliers.len();
    assert!(vertices * 10 > x.len() * 9, "{vertices} of {}", x.len());
    let ends = |column: &[i32]| {
        let of = |v: Option<&i32>| scaling[0].coordinate(*v.unwrap());
        [of(column.iter().min()), of(column.iter().max())]
    };
    let (x, y) = (ends(x), ends(y));
    let bounds = BoundingBox::new(x[0], y[0], x[1], y[1]).unwrap();
    [most, memory(columns[0].len() as u64, &bounds, &parameters)]
}

#[test]
fn it_holds_no_more_than_it_says() {
    // A thread of rayon takes about 4 KB when it first looks for work, whenever that is. So
    // there are few, all of them there and asked before the measurement.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4);
    pool.build().unwrap().install(|| {
        rayon::broadcast(|_| ());
        held(&cloud(20), 0.3, 30.0);
        check();
    });
}

fn check() {
    // Without optimization there is time for a part of it.
    let slow = cfg!(debug_assertions);
    for side in if slow { [2, 100] } else { [30, 300] } {
        let cloud = cloud(side);
        // Every point a seed or a few, and few virtual points, the most or none.
        let all = [(0.3, 30.0), (10.0, 30.0), (0.5, 500.0), (0.3, 0.0)];
        for &(res, buffer) in &all[..if slow { 1 } else { 4 }] {
            let [most, said] = held(&cloud, res, buffer);
            let of = format!("{side}², res {res}, ring {buffer}: {most} of {said}");
            println!("{of}");
            assert!(most <= said, "{of}");
            assert!(side < 300 || most > said / 3, "{of}");
        }
    }
}
