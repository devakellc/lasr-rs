//! How long `csf::classify` takes on the points of an uncompressed LAS file, and
//! how many are ground, with 1 thread and then with as many as each argument
//! says:
//!
//! ```text
//! cargo run --release -p lasr-algo --example csf -- <file.las> 2 4 8
//! ```
//!
//! A word `smooth` among the arguments switches `slope_smooth` on.

use std::num::NonZeroUsize;
use std::time::Instant;

use lasr_algo::csf::{Parameters, classify};

/// The coordinates of the points, which every point format has first.
fn read(path: &str) -> std::io::Result<[Vec<f64>; 3]> {
    let bytes = std::fs::read(path)?;
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let width = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let points = bytes[u32_at(96)..].chunks_exact(width);
    Ok([0, 1, 2].map(|axis| {
        let (scale, offset) = (f64_at(131 + 8 * axis), f64_at(155 + 8 * axis));
        let at = 4 * axis;
        let stored = |p: &[u8]| i32::from_le_bytes(p[at..at + 4].try_into().unwrap());
        points
            .clone()
            .map(|p| scale * f64::from(stored(p)) + offset)
            .collect()
    }))
}

fn main() -> std::io::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().expect("a LAS file");
    let arguments: Vec<String> = arguments.collect();
    let parameters = Parameters {
        slope_smooth: arguments.iter().any(|a| a == "smooth"),
        ..Parameters::default()
    };
    let [x, y, z] = read(&path)?;
    let threads = arguments.iter().filter_map(|a| a.parse().ok());
    for threads in std::iter::once(1).chain(threads) {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        let pool = pool.build().expect("a pool of threads");
        let start = Instant::now();
        let ground = pool
            .install(|| classify(&x, &y, &z, &parameters, NonZeroUsize::MAX))
            .expect("the ground");
        println!(
            "{threads} threads: {:.3} s, {} of {} points are ground",
            start.elapsed().as_secs_f64(),
            ground.iter().filter(|&&g| g).count(),
            ground.len(),
        );
    }
    Ok(())
}
