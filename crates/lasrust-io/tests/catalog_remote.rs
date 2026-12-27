//! Catalogs of thousands of remote files, against the local test server: the
//! memory they take (EN-42, IO-45), and the time they take under the rule of
//! the limit of requests in flight (IO-6, OQ-38), which is measured and not
//! asserted.

#![cfg(all(feature = "remote", not(miri)))]

#[path = "test_server/mod.rs"]
mod test_server;

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings, Location};
use test_server::{Fault, TestServer};

/// A LAS 1.2 file of point format 0 with `points` points, made from a
/// fixture: 227 bytes and 20 for each point.
fn las(points: u32) -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/synthetic/formats/las1.2_pdrf0.las"
    );
    let source = std::fs::read(path).unwrap();
    let mut data = source[..247].to_vec();
    assert_eq!(&data[94..104], &[227, 0, 227, 0, 0, 0, 0, 0, 0, 0]);
    data[107..111].copy_from_slice(&points.to_le_bytes());
    data.extend(source[227..247].repeat(points as usize - 1));
    data
}

/// A LAS 1.4 file with GeoTIFF keys and `n` extended records of another user,
/// each header a little more than 64 KiB after the one before.
fn far_records(n: u32) -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/synthetic/crs/wkt_evlr_and_geotiff.las"
    );
    let mut data = std::fs::read(path).unwrap();
    let start = u64::from_le_bytes(data[235..243].try_into().unwrap()) as usize;
    data.truncate(start);
    data[243..247].copy_from_slice(&n.to_le_bytes());
    let length = 66_000u64;
    for _ in 0..n {
        let mut head = [0u8; 60];
        head[2..6].copy_from_slice(b"test");
        head[20..28].copy_from_slice(&length.to_le_bytes());
        data.extend(head);
        data.resize(data.len() + length as usize, 0);
    }
    data
}

/// `n` files of one content: the query string makes each a file of its own.
fn files(server: &TestServer, n: usize) -> Vec<Location> {
    (0..n)
        .map(|i| Location::parse(&server.url(&format!("/tile.las?{i}"))).unwrap())
        .collect()
}

/// A figure of `/proc/self/status`, in bytes.
#[cfg(target_os = "linux")]
fn status(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(name)).unwrap();
    let kib = line.split_whitespace().nth(1).unwrap();
    kib.parse::<usize>().unwrap() << 10
}

/// 4,000 files of which the first request brings 64 KiB each, 256 MiB: what
/// is held is what is in flight, at most 64 of them, and what the catalog
/// keeps of each. The only test of this process that runs by default, so
/// that nothing else adds to it; the server is in it too.
#[cfg(target_os = "linux")]
#[test]
fn the_bytes_of_thousands_of_headers_are_not_held() {
    let server = TestServer::start();
    server.put("/tile.las", las(4_000));
    let inputs = files(&server, 4_000);
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    let grown = status("VmHWM:").saturating_sub(before);
    assert_eq!(catalog.sources().len(), 4_000);
    let received = sources.counts().total.metadata.bytes;
    assert_eq!(received, 4_000 * (64 << 10));
    println!("{grown} more resident for {received} received");
    assert!(grown < 80 << 20, "{grown}");
    drop(catalog);

    // Files of 1,000 extended records that lie more than 64 KiB apart, with
    // the CRS perhaps in one of them: each costs 1,001 requests, and the
    // windows read around their headers, 64 MiB for each file, are let go one
    // by one.
    server.put("/tile.las", far_records(1_000));
    let inputs = files(&server, 4);
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let catalog = Catalog::build(&inputs, &sources).unwrap();
    let grown = status("VmHWM:").saturating_sub(before);
    assert_eq!(catalog.sources().len(), 4);
    assert_eq!(sources.counts().total.metadata.requests, 4 * 1_001);
    let received = sources.counts().total.metadata.bytes;
    println!("{grown} more resident for {received} received");
    assert!(
        received > 250 << 20 && grown < 60 << 20,
        "{grown} for {received}"
    );
}

/// The case of remote headers for the rule of IO-6 (OQ-38, P1-5c): how long a
/// catalog takes and how many requests are in flight, with the product's
/// defaults and at a fixed limit of 64. Prints a table and asserts nothing
/// about time. Minutes long:
/// `cargo test --release -p lasrust-io --test catalog_remote -- --ignored
/// --nocapture headers_under_the_rule_of_the_limit`. `LASRUST_CASES` chooses
/// cases by their numbers, `0,3`.
#[test]
#[ignore = "a measurement of many minutes, which asserts nothing about time"]
fn headers_under_the_rule_of_the_limit() {
    // Files, points of each, and the milliseconds to the headers of an answer.
    let cases = [
        (3_000, 1, 280),
        (3_000, 100, 280),
        (3_000, 4_000, 280),
        (300, 1, 1_500),
        (300, 4_000, 1_500),
    ];
    let chosen = std::env::var("LASRUST_CASES").ok();
    println!(
        "| Files | Bytes received of each | To headers | Limit | Time | In flight, mean | Limit at the end |"
    );
    println!("|---|---|---|---|---|---|---|");
    for (number, (n, points, latency)) in cases.into_iter().enumerate() {
        let number = number.to_string();
        if chosen
            .as_ref()
            .is_some_and(|c| !c.split(',').any(|c| c == number))
        {
            continue;
        }
        for fixed in [true, false] {
            let server = TestServer::start();
            let data = las(points);
            let each = data.len().min(64 << 10);
            server.put("/tile.las", data);
            let delay = Duration::from_millis(latency);
            server.faults("/tile.las", vec![Fault::Delay(delay); n]);
            let mut settings = HttpSettings::default();
            if fixed {
                settings.scheduler.initial_limit = settings.scheduler.ceiling;
                settings.scheduler.interval = Duration::ZERO;
            }
            let sources = ByteSources::new(settings, Environment::default());
            let inputs = files(&server, n);
            let done = AtomicBool::new(false);
            // The scheduler shows its state when it is printed.
            let field = |text: &str, name: &str| -> Option<usize> {
                let rest = text.split_once(&format!("{name}: "))?.1;
                rest.split([',', ' ']).next()?.parse().ok()
            };
            let started = Instant::now();
            let (took, samples) = thread::scope(|scope| {
                let sampler = scope.spawn(|| {
                    let mut samples = Vec::new();
                    while !done.load(Ordering::Relaxed) {
                        let text = format!("{sources:?}");
                        let state = text.split_once("\"locked\"").is_none().then_some(());
                        let sample = state.and_then(|()| {
                            Some((field(&text, " limit")?, field(&text, "in_flight")?))
                        });
                        samples.extend(sample);
                        thread::sleep(Duration::from_millis(20));
                    }
                    samples
                });
                let catalog = Catalog::build(&inputs, &sources).unwrap();
                let took = started.elapsed();
                done.store(true, Ordering::Relaxed);
                assert_eq!(catalog.sources().len(), n);
                (took, sampler.join().unwrap())
            });
            let counts = sources.counts().total;
            assert_eq!(
                (counts.metadata.requests, counts.points.requests),
                (n as u64, 0)
            );
            let mean =
                samples.iter().map(|s| s.1).sum::<usize>() as f64 / samples.len().max(1) as f64;
            let rule = if fixed { "64, fixed" } else { "the rule" };
            println!(
                "| {n} | {each} | {latency} ms | {rule} | {:.1} s | {mean:.1} | {} |",
                took.as_secs_f64(),
                samples.last().map_or(0, |s| s.0),
            );
            // The limit second by second, where the rule moves it.
            if !fixed {
                let step = samples.len().div_ceil(40).max(1);
                let shown: Vec<usize> = samples.iter().step_by(step).map(|s| s.0).collect();
                println!("<!-- the limit over the run: {shown:?} -->");
            }
        }
    }
}

/// What a catalog that fails leaves behind in a run that goes on (IO-45): the
/// first of 200 files is no LAS file; the requests that reach the server after
/// the error, and how long the next file read through the same sources takes.
/// Prints a table and asserts nothing. Minutes long without the rule of IO-11
/// for what nobody waits for, seconds with it:
/// `cargo test --release -p lasrust-io --test catalog_remote -- --ignored
/// --nocapture what_follows_an_error`.
#[test]
#[ignore = "a measurement, which asserts nothing"]
fn what_follows_an_error() {
    let seconds = Duration::from_secs;
    let late = |ms| Fault::Delay(Duration::from_millis(ms));
    let cases = [
        ("answer after 0.1 s", late(100), seconds(30), 5),
        ("answer after 1.5 s", late(1_500), seconds(30), 5),
        ("503", Fault::Status(503), seconds(30), 5),
        ("stall, no retry", Fault::Stall, seconds(2), 0),
        ("stall, one retry", Fault::Stall, seconds(2), 1),
        ("stall, five retries", Fault::Stall, seconds(2), 5),
    ];
    println!("| The other files | Requests before the error | After it | The next file, s |");
    println!("|---|---|---|---|");
    for (name, fault, timeout, retries) in cases {
        for _ in 0..3 {
            let server = TestServer::start();
            server.put("/tile.las", las(1));
            server.put("/bad.las", "no LAS file");
            server.faults("/tile.las", vec![fault.clone(); 2_000]);
            server.put("/next.las", las(1));
            let mut settings = HttpSettings::default();
            settings.headers_timeout = timeout;
            settings.read_timeout = timeout;
            settings.scheduler.retries = retries;
            let sources = ByteSources::new(settings, Environment::default());
            let at = |path: &str| Location::parse(&server.url(path)).unwrap();
            let mut inputs = files(&server, 200);
            inputs[0] = at("/bad.las");
            Catalog::build(&inputs, &sources).unwrap_err();
            let before = server.seen().len();
            let started = Instant::now();
            Catalog::build(&[at("/next.las")], &sources).unwrap();
            let took = started.elapsed().as_secs_f64();
            // Until nothing more comes: what waits for a retry does so for
            // less than 7 s.
            let mut seen = server.seen().len();
            let mut since = Instant::now();
            while since.elapsed() < seconds(8) {
                thread::sleep(Duration::from_millis(50));
                if server.seen().len() != seen {
                    (seen, since) = (server.seen().len(), Instant::now());
                }
            }
            // Without the next file.
            println!("| {name} | {before} | {} | {took:.2} |", seen - before - 1);
            sources.cancel();
        }
    }
}
