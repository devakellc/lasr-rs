//! What a whole read of metadata makes the process hold (IO-11, IO-15), by
//! the memory it has resident, as `laz_memory.rs` measures it, in a process
//! that runs nothing else but a small test of the test server.

#![cfg(all(target_os = "linux", feature = "remote", not(miri)))]

#[path = "test_server/mod.rs"]
mod test_server;

use std::fs;
use std::sync::Arc;

use lasrust_io::{Batch, BatchRead, ByteSources, Environment, HttpSettings, Location, ReadKind};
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

/// An object of N bytes: twice N at the peak, the copy that is kept and that
/// of the reader, and N once the reader dropped its own, however many reads
/// asked for it.
#[test]
fn a_whole_read_of_metadata_holds_two_copies_and_keeps_one() {
    const N: u64 = 64 * MIB;
    let server = TestServer::start();
    server.put("/a", vec![7; N as usize]);
    let location = Location::parse(&server.url("/a")).unwrap();
    // One request a time, that nothing but the reads is counted.
    let measure = |faults: Vec<Fault>, mosts: &[u64]| {
        server.faults("/a", faults);
        // The peak starts again from what is resident now.
        fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = status("VmRSS:");
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let source = sources.open(&location).unwrap();
        for &most in mosts {
            let read = BatchRead::whole(Arc::clone(&source), ReadKind::Metadata, most);
            let (_, bytes) = Batch::new([read]).next().unwrap();
            assert_eq!(bytes.unwrap().len() as u64, N);
        }
        let peak = status("VmHWM:") - before;
        let kept = status("VmRSS:").saturating_sub(before);
        println!(
            "{mosts:?}: peak {} MiB, kept {} MiB",
            peak / MIB,
            kept / MIB
        );
        (peak, kept)
    };
    for faults in [vec![], vec![Fault::Chunked(None)]] {
        let (peak, kept) = measure(faults, &[N, 2 * N, 3 * N]);
        assert!(peak < 2 * N + 24 * MIB, "{} MiB", peak / MIB);
        assert!(kept < N + 24 * MIB, "{} MiB", kept / MIB);
    }
}
