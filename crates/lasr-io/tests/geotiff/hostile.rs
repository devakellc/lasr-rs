//! Damaged files through the body of the fuzz target: refused or read, never a
//! crash or a hang.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::budget::unmetered;
use super::{Random, fuzz_geotiff, golden};

/// Small files of every layout, compression and type, with their names.
fn seeds() -> Vec<(String, Vec<u8>)> {
    let dir = golden::path("tests/golden/geotiff_read");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tif"))
        .collect();
    paths.sort();
    let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
    let files = paths.iter().map(|p| (name(p), std::fs::read(p).unwrap()));
    files.filter(|(_, f)| f.len() < 40_000).collect()
}

/// Runs the body on `each` damaged copies of each file, on all threads there are. The
/// numbers of a file follow from its place alone, so that a copy that fails is the same
/// again without the other files.
fn damage(each: usize) {
    let seeds = seeds();
    let next = AtomicUsize::new(0);
    let of_thread = || {
        let (mut read, mut slowest) = (0, (Duration::ZERO, String::new()));
        loop {
            let place = next.fetch_add(1, Relaxed);
            let Some((name, data)) = seeds.get(place) else {
                return (read, slowest);
            };
            let mut random = Random(77 + place as u64);
            for copy in 0..each {
                let d = damaged(data, &mut random);
                let begun = Instant::now();
                let body = AssertUnwindSafe(|| fuzz_geotiff::read(&d, unmetered));
                match catch_unwind(body) {
                    Ok(is_read) => read += usize::from(is_read),
                    // The message of the first panic is printed already.
                    Err(_) => panic!("copy {copy} of {name}, the file {place}"),
                }
                if begun.elapsed() > slowest.0 {
                    slowest = (begun.elapsed(), format!("copy {copy} of {name}"));
                }
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (mut read, mut slowest) = (0, (Duration::ZERO, String::new()));
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..threads).map(|_| scope.spawn(of_thread)).collect();
        for one in all {
            let (more, slow) = one.join().unwrap_or_else(|panic| resume_unwind(panic));
            read += more;
            slowest = slowest.clone().max(slow);
        }
    });
    let total = each * seeds.len();
    println!("{read} of {total} read, the slowest {slowest:?}");
    assert!(
        read > total / 10 && read < total * 95 / 100,
        "{read} of {total}"
    );
}

/// A copy with up to three other bytes, and now and then without its end.
fn damaged(data: &[u8], random: &mut Random) -> Vec<u8> {
    let mut d = data.to_vec();
    for _ in 0..1 + random.below(3) {
        // Half of them where the directory and its values are.
        let end = if random.below(2) == 0 { 400 } else { d.len() };
        let at = random.below(end.min(d.len()) as u32) as usize;
        d[at] = match random.below(4) {
            0 => 0,
            1 => 0xFF,
            2 => d[at] ^ 1 << random.below(8),
            _ => random.next() as u8,
        };
    }
    if random.below(8) == 0 {
        d.truncate(random.below(d.len() as u32) as usize);
    }
    d
}

#[test]
fn damaged_files_are_read_or_refused() {
    damage(4);
}

#[test]
fn damaged_files_beside_a_raster_are_read_or_refused() {
    let path = golden::path("tests/golden/geotiff/crs_aux_esri.tif.aux.xml");
    let data = std::fs::read(path).unwrap();
    assert!(fuzz_geotiff::beside(&data, unmetered));
    for end in 0..data.len() {
        fuzz_geotiff::beside(&data[..end], unmetered);
    }
    let mut random = Random(78);
    let mut read = 0;
    for _ in 0..5000 {
        let mut d = data.clone();
        for _ in 0..1 + random.below(3) {
            let at = random.below(d.len() as u32) as usize;
            d[at] = b"<>&;/\"' S!-["[random.below(12) as usize];
        }
        read += usize::from(fuzz_geotiff::beside(&d, unmetered));
    }
    assert!(read > 500 && read < 4500, "{read}");
}

#[test]
#[ignore = "takes minutes"]
fn many_damaged_files_are_read_or_refused_large_fixtures() {
    damage(4_000);
}
