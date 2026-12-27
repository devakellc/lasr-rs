//! What reading a window of a remote raster makes the process hold: what
//! `GeoTiff::memory` says, and the bytes on their way, which count for IO-14 and
//! which a run takes off its budget for all its reads (EN-23). Measured as in
//! `arrival_memory.rs`, in a process of its own; the server is in this one.

#![cfg(all(target_os = "linux", target_env = "gnu", feature = "remote", not(miri)))]

#[path = "test_server/mod.rs"]
mod test_server;

use std::fs;

use lasrust_io::geotiff::GeoTiff;
use lasrust_io::{ByteSources, Environment, HttpSettings, Location};
use test_server::TestServer;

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

/// A raster of bytes in strips of one row that are not compressed.
fn strips(rows: u32, cols: u32) -> Vec<u8> {
    let tables = 8 + 2 + 9 * 12 + 4 + 8 * 8;
    let data = tables + 8 * rows;
    let mut out = b"II*\0\x08\0\0\0\x09\0".to_vec();
    for (id, kind, count, value) in [
        (256u16, 4u16, 1, cols),
        (257, 4, 1, rows),
        (258, 3, 1, 8),
        (259, 3, 1, 1),
        (273, 4, rows, tables),
        (278, 3, 1, 1),
        (279, 4, rows, tables + 4 * rows),
        (33550, 12, 2, tables - 64),
        (33922, 12, 6, tables - 48),
    ] {
        out.extend(id.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(u32::to_le_bytes(count));
        out.extend(value.to_le_bytes());
    }
    out.extend([0; 4]);
    out.extend([1.0f64; 8].iter().flat_map(|v| v.to_le_bytes()));
    out.extend((0..rows).flat_map(|r| (data + r * cols).to_le_bytes()));
    out.extend((0..rows).flat_map(|_| cols.to_le_bytes()));
    out.extend((0..rows).flat_map(|r| (0..cols).map(move |c| (r + c) as u8)));
    out
}

/// Set for the process that measures: the URL, the rows, and the bytes on their
/// way at most.
const MEASURES: &str = "LASRUST_TEST_MEASURES_RASTER";

fn measured(rows: u32, cols: u32, held: u64) -> String {
    let server = TestServer::start();
    server.put("/a.tif", strips(rows, cols));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture", "measure_a_column"]);
    child.env(MEASURES, format!("{} {rows} {held}", server.url("/a.tif")));
    child.env_remove("GLIBC_TUNABLES");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("MALLOC_") {
            child.env_remove(name);
        }
    }
    child.env("MALLOC_MMAP_THRESHOLD_", (128 << 10).to_string());
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    println!("{text}");
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("peak"), "{text}");
    text
}

/// A column of 1,000 strips of 60 KB, with what lies between: 60 MB.
#[test]
fn a_column_holds_what_the_reader_and_the_scheduler_say() {
    measured(1000, 60_000, 8 * MIB);
}

/// Many ranges of a few bytes: what is noted of each.
#[test]
fn many_strips_hold_what_the_reader_says() {
    measured(20_000, 200, MIB);
}

#[test]
#[ignore = "run by the others"]
fn measure_a_column() {
    let Ok(asked) = std::env::var(MEASURES) else {
        return;
    };
    let [url, rows, held] = asked.split(' ').collect::<Vec<_>>()[..] else {
        panic!("{asked}");
    };
    let (rows, held): (u32, u64) = (rows.parse().unwrap(), held.parse().unwrap());
    let mut settings = HttpSettings::default();
    settings.scheduler.max_held_bytes = held;
    let sources = ByteSources::new(settings, Environment::default());
    let source = sources.open(&Location::parse(url).unwrap()).unwrap();
    let tiff = GeoTiff::open(source).unwrap();
    let mut cells = vec![1.0; rows as usize];
    // The connections and threads of the scheduler, and the tables.
    tiff.read(1, 0..1, 5..6, &mut cells[..1]).unwrap();
    fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    tiff.read(1, 0..rows, 5..6, &mut cells).unwrap();
    assert!(cells.iter().zip(5..).all(|(&v, i)| v == f32::from(i as u8)));
    let peak = status("VmHWM:") - before;
    println!(
        "peak {} KiB, the reader {} KiB, on their way {} KiB",
        peak >> 10,
        tiff.memory() >> 10,
        held >> 10
    );
    assert!(peak <= tiff.memory() + held);
}
