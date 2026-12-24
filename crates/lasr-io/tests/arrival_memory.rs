//! What bodies without end make the process hold while they arrive (IO-14): the
//! most memory resident, measured as in `header_memory.rs`, in a process of its
//! own whose blocks go back to the system when they are freed.

#![cfg(all(target_os = "linux", target_env = "gnu", feature = "remote", not(miri)))]

#[path = "test_server/mod.rs"]
mod test_server;

use std::fs;

use lasr_io::{Batch, BatchRead, ByteSources, Environment, HttpSettings, Location, ReadKind};
use test_server::{Fault, TestServer};

const MIB: u64 = 1 << 20;

/// A count of `/proc/self/status`, in bytes.
fn status(name: &str) -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(name)).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u64>()
        .unwrap()
        << 10
}

/// Set for the process that measures.
const MEASURES: &str = "LASR_TEST_MEASURES_ARRIVALS";

#[test]
fn bodies_without_end_stay_within_the_bound() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture", "measure_bodies"]);
    child.env(MEASURES, "1");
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
    assert!(text.contains("peak"), "{text}");
}

/// A hostile server that sends 64 bodies without end at once: what arrives is
/// bounded by the setting, not by the longest object of each (IO-14). Before,
/// 64 times 16 MiB would have been in memory.
#[test]
#[ignore = "run by bodies_without_end_stay_within_the_bound"]
fn measure_bodies() {
    // Nothing to measure when the ignored tests are run by hand.
    if std::env::var_os(MEASURES).is_none() {
        return;
    }
    let server = TestServer::start();
    let mut settings = HttpSettings::default();
    settings.scheduler.initial_limit = 64;
    settings.scheduler.max_held_bytes = 32 * MIB;
    let sources = ByteSources::new(settings, Environment::default());
    let reads: Vec<_> = (0..64)
        .map(|i| {
            let path = format!("/{i}");
            server.put(&path, "");
            // All of them start before the first sends.
            let mut faults = vec![Fault::HoldThen(64, Box::new(Fault::Endless))];
            faults.extend(vec![Fault::Endless; 40]);
            server.faults(&path, faults);
            let source = sources.open(&Location::parse(&server.url(&path)).unwrap());
            BatchRead::whole(source.unwrap(), ReadKind::Points, 16 * MIB)
        })
        .collect();
    fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let mut failed = 0;
    for (_, read) in Batch::new(reads) {
        let error = read.unwrap_err().to_string();
        assert!(error.contains("more than the 16777216 bytes"), "{error}");
        failed += 1;
    }
    let peak = status("VmHWM:") - before;
    let counts = sources.counts().total.points;
    println!("peak {} MiB, {counts:?}", peak / MIB);
    assert_eq!(failed, 64);
    assert!(peak < 120 * MIB, "{} MiB", peak / MIB);
}
