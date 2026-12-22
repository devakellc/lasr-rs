//! Hostile CRS, in bounded time: the body of the fuzz target `crs`
//! (`fuzz/src/crs.rs`, QR-8), which the nightly job runs under libFuzzer, here
//! on stable and on the three platforms, over the WKT strings of
//! `tests/data/wkt`, the seeds of `fuzz/seeds/crs`, and a deterministic loop
//! of mutations of them. Nothing counts allocations here
//! (`budget::unmetered`); the tests of the fuzz package do.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

use std::path::Path;

#[path = "../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../fuzz/src/crs.rs"]
mod fuzz_crs;

use budget::unmetered;

/// The files of a directory of the repository, by name.
fn files(dir: &[&str]) -> Vec<(String, Vec<u8>)> {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    path.extend(dir);
    let mut found: Vec<_> = std::fs::read_dir(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .map(|entry| entry.unwrap().path())
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&p).unwrap())
        })
        .collect();
    found.sort();
    found
}

#[test]
fn wkt_strings_and_seeds_through_the_fuzz_target() {
    let real = files(&["tests", "data", "wkt"]);
    assert!(real.len() >= 38);
    for (name, data) in &real {
        assert!(fuzz_crs::read(data, unmetered), "{name}");
    }
    let made = files(&["fuzz", "seeds", "crs"]);
    assert!(made.len() >= 9);
    for (name, data) in &made {
        // The WKT made to cost the most parse; the one too long does not.
        let parses = name.starts_with("budget_");
        assert_eq!(fuzz_crs::read(data, unmetered), parses, "{name}");
    }
}

#[test]
fn deterministic_mutations() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as usize % n
    };
    let mut sources = files(&["tests", "data", "wkt"]);
    sources.extend(files(&["fuzz", "seeds", "crs"]));
    // Those near or beyond the limit would take the time of all the others.
    sources.retain(|(_, data)| data.len() < 4096);
    let (mut parsed, mut total) = (0, 0);
    for (_, data) in &sources {
        for _ in 0..500 {
            let mut d = data.clone();
            for _ in 0..1 + next(3) {
                if d.is_empty() {
                    break;
                }
                let at = next(d.len());
                match next(4) {
                    // A byte that means something in a WKT, or any.
                    0 => d[at] = b"[](),\" \0"[next(8)],
                    1 => d[at] = next(256) as u8,
                    // A piece left out, or repeated.
                    2 => drop(d.drain(at..(at + next(40)).min(d.len()))),
                    _ => {
                        let piece = d[at..(at + next(200)).min(d.len())].to_vec();
                        d.splice(at..at, piece);
                    }
                }
            }
            parsed += usize::from(fuzz_crs::read(&d, unmetered));
            total += 1;
        }
    }
    // Some mutations leave a WKT that parses, some do not.
    assert!(parsed > total / 20 && parsed < total, "{parsed} of {total}");
}
