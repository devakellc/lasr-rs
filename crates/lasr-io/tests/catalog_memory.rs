//! What the catalog of a VPC makes the process hold (EN-42, IO-46), against
//! the size of the `.vpc` file: the most memory resident at once, which Linux
//! counts for each process (`VmHWM` in `/proc/self/status`, set back by
//! writing 5 to `/proc/self/clear_refs`), since a counting allocator needs
//! `unsafe`, which this crate does not allow. One test in its own process, so
//! that nothing else adds to it. The budgets of the fuzz target count bytes
//! and not pages, on files of 256 KiB at most; here the files are of tens of
//! megabytes, and go through the whole catalog.

#![cfg(all(target_os = "linux", not(miri)))]

use std::fmt::Write as _;
use std::path::Path;

use lasr_io::{ByteSources, Catalog, Environment, HttpSettings, Location};

/// A figure of `/proc/self/status`, in bytes.
fn status(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(name)).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<usize>()
        .unwrap()
        << 10
}

/// Writes a VPC of `n` features, each given by its href and its other
/// properties, and builds its catalog. Returns the size of the file and the
/// most memory that building it added.
fn cost(dir: &Path, n: usize, feature: impl Fn(usize) -> (String, String)) -> (usize, usize) {
    let mut text = String::from("{\"type\":\"FeatureCollection\",\"features\":[");
    for i in 0..n {
        let (href, more) = feature(i);
        let comma = if i == 0 { "" } else { "," };
        write!(
            text,
            "{comma}{{\"type\":\"Feature\",\"stac_version\":\"1.0\",\"assets\":{{\"\":{{\"href\":\
             \"{href}\"}}}},\"properties\":{{\"pc:count\":1,\"proj:bbox\":[0,0,1,1]{more}}}}}"
        )
        .unwrap();
    }
    text.push_str("]}");
    let path = dir.join("a.vpc");
    std::fs::write(&path, &text).unwrap();
    let size = text.len();
    drop(text);
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let catalog = Catalog::build(&[Location::Local(path)], &sources).unwrap();
    let peak = status("VmHWM:");
    assert_eq!(catalog.sources().len(), n);
    (size, peak.saturating_sub(before))
}

#[test]
fn a_vpc_costs_memory_in_proportion_to_its_size() {
    let dir = std::env::temp_dir().join(format!("lasr-memory-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let check = |what: &str, (size, grown): (usize, usize), times: usize| {
        println!("{what}: {size} bytes, {grown} more resident");
        assert!(size > 5 << 20, "{what}: {size}");
        assert!(grown < times * size, "{what}: {grown} for {size}");
    };
    // Remote files, which the file system is not asked about.
    let href = |i: usize| format!("s3://bkt/{i}");
    let none = String::new;

    // First, since memory that an earlier case gave back to the allocator and
    // not to the system would not count.
    //
    // A directory whose path is long: each source holds its own path, once
    // (IO-46).
    let n = 10_000;
    let mut deep = dir.clone();
    while deep.as_os_str().len() < 3_500 {
        deep.push("d".repeat(200));
    }
    std::fs::create_dir_all(&deep).unwrap();
    for i in 0..n {
        std::fs::write(deep.join(i.to_string()), "").unwrap();
    }
    let (size, grown) = cost(&deep, n, |i| (i.to_string(), none()));
    let paths = n * deep.as_os_str().len();
    println!("deep: {size} bytes, {paths} of paths, {grown} more resident");
    assert!(grown < 4 * size + paths * 5 / 4, "{grown} for {paths}");
    // The smallest features, each with a file of its own: what is kept of a
    // source, and the lists that grow.
    check("small", cost(&dir, 100_000, |i| (href(i), none())), 12);
    // Each with a CRS of its own.
    let crs = |i| (href(i), format!(",\"proj:wkt2\":\"PROJCS[\\\"{i}\\\"]\""));
    check("crs", cost(&dir, 100_000, crs), 12);
    // Millions of values that are not read: the file, once. A tree of them
    // takes 16 times it and more.
    let zeros = "0,".repeat(8 << 20);
    let ignored = |i| (href(i), format!(",\"x\":[{zeros}0]"));
    check("ignored", cost(&dir, 1, ignored), 3);
    // One WKT, as long as the file: kept as text (D75). Parsed, it takes 60
    // times its length.
    let long = format!(",\"proj:wkt2\":\"A[{zeros}0]\"");
    check("wkt", cost(&dir, 1, |i| (href(i), long.clone())), 6);
    let _ = std::fs::remove_dir_all(&dir);
}
