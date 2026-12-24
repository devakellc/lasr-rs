//! Damaged files through the body of the fuzz target: refused or read, never a
//! crash or a hang.

use super::budget::unmetered;
use super::{Random, fuzz_geotiff, golden};

/// Small files of every layout, compression and type.
fn seeds() -> Vec<Vec<u8>> {
    let dir = golden::path("tests/golden/geotiff_read");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tif"))
        .collect();
    paths.sort();
    let files = paths.iter().map(|p| std::fs::read(p).unwrap());
    files.filter(|f| f.len() < 40_000).collect()
}

/// Runs the body on `each` damaged copies of each file.
fn damage(each: usize) {
    let mut random = Random(77);
    let (mut read, mut total) = (0, 0);
    for data in seeds() {
        for _ in 0..each {
            let mut d = data.clone();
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
            read += usize::from(fuzz_geotiff::read(&d, unmetered));
            total += 1;
        }
    }
    assert!(
        read > total / 10 && read < total * 95 / 100,
        "{read} of {total}"
    );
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
