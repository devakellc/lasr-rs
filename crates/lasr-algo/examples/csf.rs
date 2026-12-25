//! How long `csf::classify` takes on the points of an uncompressed LAS file, and
//! how many are ground, with 1 thread and then with as many as each argument
//! says:
//!
//! ```text
//! cargo run --release -p lasr-algo --example csf -- <file.las> 2 4 8
//! ```
//!
//! A word `smooth` among the arguments switches `slope_smooth` on, and those like
//! `resolution=1` and `iterations=100` set `cloth_resolution` and `iterations`.
//!
//! With `alone` the run with 1 thread before the others is left out.
//!
//! With `cloths=4` that many cloths over the points lie side by side on the pool, each on
//! `most=1` threads at most where that is said.
//!
//! With `chunks` and a size it tells instead how many points get another class when
//! each square of that size has a cloth of its own, over the points within each of the
//! buffers that follow:
//!
//! ```text
//! cargo run --release -p lasr-algo --example csf -- <file.las> chunks 100 2.5 10 40
//! ```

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

/// What a cloth for each square of this size does to the classes.
fn chunks([x, y, z]: &[Vec<f64>; 3], parameters: &Parameters, size: f64, buffers: &[f64]) {
    let ground = |points: &[usize]| {
        let [x, y, z] = [x, y, z].map(|of| points.iter().map(|&p| of[p]).collect::<Vec<_>>());
        classify(&x, &y, &z, parameters, NonZeroUsize::MAX, &|| false)
            .expect("the ground")
            .points
    };
    let all: Vec<usize> = (0..x.len()).collect();
    let whole = ground(&all);
    let cell = |point: usize| [x[point], y[point]].map(|v| (v / size).floor() as i64);
    let mut cells: Vec<[i64; 2]> = all.iter().map(|&point| cell(point)).collect();
    cells.sort_unstable();
    cells.dedup();
    println!("{} points, {} chunks of {size}", all.len(), cells.len());
    for &buffer in buffers {
        // Points that are ground in one chunk alone, in many alone; of both, those
        // further from the edge than this.
        const FAR: f64 = 10.0;
        let (mut lost, mut won, mut far, mut read) = (0, 0, 0, 0);
        for of in &cells {
            let [west, south] = of.map(|of| of as f64 * size);
            let near = |v: f64, low: f64| v >= low - buffer && v <= low + size + buffer;
            let points = all.iter().copied();
            let points: Vec<usize> = points
                .filter(|&p| near(x[p], west) && near(y[p], south))
                .collect();
            read += points.len();
            for (&point, is) in points.iter().zip(ground(&points)) {
                if cell(point) != *of || is == whole[point] {
                    continue;
                }
                let (dx, dy) = (x[point] - west, y[point] - south);
                let edge = dx.min(size - dx).min(dy).min(size - dy);
                far += usize::from(edge > FAR);
                *if is { &mut won } else { &mut lost } += 1;
            }
        }
        println!(
            "buffer {buffer}: {} other classes, {lost} lose the ground, {won} become it, \
             {far} beyond {FAR} from an edge; {:.2} times the points",
            lost + won,
            read as f64 / all.len() as f64,
        );
    }
}

fn main() -> std::io::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().expect("a LAS file");
    let arguments: Vec<String> = arguments.collect();
    let of = |key: &str| arguments.iter().find_map(|a| a.strip_prefix(key));
    let mut parameters = Parameters {
        slope_smooth: arguments.iter().any(|a| a == "smooth"),
        ..Parameters::default()
    };
    if let Some(resolution) = of("resolution=") {
        parameters.cloth_resolution = resolution.parse().expect("a number");
    }
    if let Some(iterations) = of("iterations=") {
        parameters.iterations = iterations.parse().expect("a number");
    }
    let count = |key: &str| of(key).map(|count| count.parse().expect("a number"));
    let most = count("most=").map_or(NonZeroUsize::MAX, |most| {
        NonZeroUsize::new(most).expect("above 0")
    });
    let cloths = count("cloths=").unwrap_or(1);
    let points = read(&path)?;
    if let Some(at) = arguments.iter().position(|a| a == "chunks") {
        let numbers = arguments[at + 1..].iter().filter_map(|a| a.parse().ok());
        let numbers: Vec<f64> = numbers.collect();
        let (&size, buffers) = numbers.split_first().expect("the size of the chunks");
        chunks(&points, &parameters, size, buffers);
        return Ok(());
    }
    let [x, y, z] = points;
    let threads = arguments.iter().filter_map(|a| a.parse().ok());
    let first = arguments.iter().all(|a| a != "alone").then_some(1);
    for threads in first.into_iter().chain(threads) {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        let pool = pool.build().expect("a pool of threads");
        let start = Instant::now();
        let one = || classify(&x, &y, &z, &parameters, most, &|| false).expect("the ground");
        // As the chunks of the engine: each on a thread that waits for the pool.
        let ground = std::thread::scope(|scope| {
            let cloths: Vec<_> = (0..cloths)
                .map(|_| scope.spawn(|| pool.install(one)))
                .collect();
            let mut grounds = cloths.into_iter().map(|cloth| cloth.join());
            grounds.next_back().expect("a cloth").expect("the ground")
        });
        println!(
            "{threads} threads: {:.3} s, {} of {} points are ground",
            start.elapsed().as_secs_f64(),
            ground.points.iter().filter(|&&g| g).count(),
            ground.points.len(),
        );
        if let Some(hanging) = ground.hanging {
            println!("the cloth did not arrive: {hanging:?}");
        }
    }
    Ok(())
}
