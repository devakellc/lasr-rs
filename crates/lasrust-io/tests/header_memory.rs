//! What the catalog of a file with a hostile header makes the process hold
//! (IO-33, D134), and that of 64 read at once: the most memory resident,
//! measured as in `catalog_memory.rs`. `fuzz/tests/headers.rs` counts what
//! one file of each kind takes to the kilobyte; here one kind shows a copy of
//! the records of a file, and what the scheduler and the threads that read 64
//! at once hold besides, such as bytes kept after they were taken.
//!
//! Once a program has freed a large block, glibc keeps those it frees later,
//! more or less of them by chance, unless the size from which a block goes
//! back to the system is set when the process starts. So the test starts its
//! own program again with that size set (`MALLOC_MMAP_THRESHOLD_`), and
//! without other settings of glibc. `lasrust` runs without: it holds more
//! resident than is measured here, up to twice as much for 64 files, which
//! IO-33 gives.

#![cfg(all(target_os = "linux", target_env = "gnu", not(miri)))]

#[path = "../../../fuzz/src/headers.rs"]
#[allow(dead_code)]
mod headers;
#[path = "scratch/mod.rs"]
mod scratch;
#[cfg(feature = "remote")]
#[path = "test_server/mod.rs"]
mod test_server;

use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings, Location};

/// A directory that is deleted also when a check fails.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether the system gives huge pages to memory that did not ask for them:
/// blocks are then resident in steps of 2 MiB, and 64 files take more than the
/// limit though nothing holds more.
#[cfg(feature = "remote")]
fn huge_pages() -> bool {
    std::fs::read_to_string("/sys/kernel/mm/transparent_hugepage/enabled")
        .is_ok_and(|s| s.contains("[always]"))
}

/// Set for the process that measures.
const MEASURES: &str = "LASRUST_TEST_MEASURES_HEADERS";

/// A figure of `/proc/self/status`, in kB of 1,000 bytes.
fn status(name: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(name)).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib * 1024 / 1000
}

/// Builds the catalog of `inputs`, and fails when that makes `most` MB more
/// resident.
fn check(inputs: &[Location], settings: HttpSettings, most: u64) {
    let sources = ByteSources::new(settings, Environment::default());
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let catalog = Catalog::build(inputs, &sources);
    let grown = status("VmHWM:").saturating_sub(before);
    assert_eq!(catalog.unwrap().sources().len(), inputs.len());
    let count = inputs.len();
    println!("files: {count}, {grown} kB more resident, of {most} MB");
    assert!(grown < most * 1000, "{count} files: {grown} kB");
}

#[test]
fn hostile_headers_stay_within_their_limits() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture", "measure_headers"]);
    child.env(MEASURES, "1");
    // Other settings of glibc change what is measured, such as
    // `MALLOC_TOP_PAD_`, or `glibc.malloc.hugetlb`, which makes blocks take
    // whole huge pages.
    child.env_remove("GLIBC_TUNABLES");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("MALLOC_") {
            child.env_remove(name);
        }
    }
    child.env("MALLOC_MMAP_THRESHOLD_", (128 << 10).to_string());
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    println!("{text}");
    assert!(output.status.success(), "{output:?}");
    // It did run.
    assert!(text.contains("files: 1,"), "{text}");
}

#[test]
#[ignore = "run by hostile_headers_stay_within_their_limits"]
fn measure_headers() {
    // Nothing to measure when the ignored tests are run by hand.
    if std::env::var_os(MEASURES).is_none() {
        return;
    }
    let file = headers::file(&headers::empty(), &[headers::long_wkt()]);

    let dir = Scratch(scratch::fresh_dir(std::env::temp_dir(), "header"));
    let path = dir.0.join("a.las");
    std::fs::write(&path, &file).unwrap();
    let one = [Location::local(path)];
    // 11 or 12 MB are measured, and 16 or 17 with a copy of the records.
    check(&one, HttpSettings::default(), 14);
    drop(dir);

    #[cfg(feature = "remote")]
    if huge_pages() {
        println!("64 files are not measured: transparent huge pages are always on");
    } else {
        let server = test_server::TestServer::start();
        // The query string makes each a file of its own.
        let inputs: Vec<_> = (0..64)
            .map(|i| Location::parse(&server.url(&format!("/a.las?{i}"))).unwrap())
            .collect();
        // 64 requests at once from the start.
        let mut settings = HttpSettings::default();
        settings.scheduler.initial_limit = 64;
        settings.scheduler.interval = std::time::Duration::ZERO;
        server.put("/a.las", file);
        // 64 times what one takes, 690 MB, if all held their most at the same
        // moment: 440 to 540 are measured, and 730 to 760 when the bytes read
        // are kept in the scheduler.
        check(&inputs, settings, 690);
    }
}
