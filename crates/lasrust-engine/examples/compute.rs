//! A loop that only computes, on some threads: what the threads of a machine can speed
//! up at most, beside which QR-6 holds a pipeline.
//!
//! ```text
//! cargo run --release -p lasrust-engine --example compute -- [threads=16] [pieces=2048]
//! ```
//!
//! Each thread takes the next piece until none is left, as the pool does with the units
//! of a run. A piece is the same work each time, a few milliseconds of whole numbers
//! and floating point on 8 KiB, which stay in the first cache of a core: no thread
//! waits for memory, for a file or for another thread. What is left to slow the threads
//! down is the machine: the clock, which falls when many cores work, and cores that two
//! of the threads share.
//!
//! The line `RESULT` is for `tools/bench/whole.py`.

use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Instant;

/// The values that a piece works on, and how often it goes over them.
const VALUES: usize = 1024;
const TIMES: u64 = 2_000;

fn piece(number: u64) -> u64 {
    let mut values = [0_u64; VALUES];
    for (i, value) in values.iter_mut().enumerate() {
        *value = number.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ i as u64;
    }
    let mut carried = number;
    let mut highest = f64::MIN;
    for _ in 0..TIMES {
        for value in &mut values {
            // As a decoder does: each step needs the one before.
            carried = (carried ^ (carried >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            carried ^= *value;
            *value = value.rotate_left(7).wrapping_add(carried);
            // As a raster does: the highest of the scaled values.
            let scaled = f64::from((*value >> 40) as u32) * 0.01;
            if scaled > highest {
                highest = scaled;
            }
        }
    }
    carried ^ highest.to_bits()
}

fn main() {
    let option = |name: &str, default: u64| {
        let given = std::env::args().skip(1).find_map(|argument| {
            let (key, value) = argument.split_once('=')?;
            (key == name).then(|| value.parse().expect("a number"))
        });
        given.unwrap_or(default)
    };
    let (threads, pieces) = (option("threads", 1), option("pieces", 2048));
    let (next, sum) = (AtomicU64::new(0), AtomicU64::new(0));
    let start = Instant::now();
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    if number >= pieces {
                        break;
                    }
                    sum.fetch_add(black_box(piece(number)), Ordering::Relaxed);
                }
            });
        }
    });
    let seconds = start.elapsed().as_secs_f64();
    println!(
        "RESULT threads={threads} pieces={pieces} wall_s={seconds:.4} sum={}",
        sum.load(Ordering::Relaxed)
    );
}
