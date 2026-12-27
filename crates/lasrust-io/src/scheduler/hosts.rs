//! The runs of the scheduler against a real host that the plan's note on P2b-4 asks
//! for, 3 to 6: whether the limit of requests in flight comes back after a fall, the
//! time of thousands of headers, a slow link and one that stops, and objects that are
//! not there. `tools/bench/hosts.py` runs them and makes the table:
//!
//! ```text
//! HOST_TILES=tiles.txt HOST_RUN=headers cargo test --release -p lasrust-io --lib \
//!     scheduler::hosts::run_against_a_host -- --ignored --nocapture
//! ```
//!
//! `HOST_TILES` names a file with a URL of a public tile of at least 16 KiB on each
//! line. `HOST_RUN` is `long`, whose seconds `HOST_SECONDS` gives, `headers`, `slow`,
//! `stops` or `absent`. Every run ends when it has fetched `MOST` bytes or lasted
//! its time, and says so. Requests are anonymous.

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::candidates::Fixed;
use super::clock::Clock;
use super::limit::{Limit, Rule};
use super::retry::Jitter;
use super::{ScheduledObject, Scheduler};
use crate::batch::{Batch, BatchRead, ReadKind};
use crate::env::Environment;
use crate::http::HttpClient;
use crate::location::Url;
use crate::settings::HttpSettings;
use crate::source::ByteSource;

const KIB: u64 = 1024;
/// The most bytes that a run fetches, but for those in flight when it is reached.
const MOST: u64 = 600_000_000;

/// The first bytes of a tile, or all of them.
#[derive(Clone, Copy)]
enum Part {
    Head(u64, ReadKind),
    Whole,
}

/// Reads that are handed over together, so long after the start.
struct Burst {
    at: Duration,
    reads: Vec<(String, Part)>,
}

/// What a run gave.
#[derive(Default)]
struct Told {
    done: usize,
    failed: usize,
    /// The first read that failed, that its burst was told of.
    error: Option<String>,
    seconds: f64,
    /// Why it was ended before its reads, if it was.
    ended: Option<&'static str>,
    /// The limit at the end of each second.
    limits: Vec<usize>,
    requests: u64,
    bytes: u64,
    retries: u64,
    throttled: u64,
}

impl Told {
    /// How often the limit fell, and how many seconds it took at most until it was
    /// again where it had fallen from, `None` when it was not once.
    fn falls(&self) -> (usize, Option<usize>) {
        let (mut falls, mut longest) = (0, Some(0));
        for (at, pair) in self.limits.windows(2).enumerate() {
            if pair[1] < pair[0] {
                falls += 1;
                let back = self.limits[at + 1..].iter().position(|l| *l >= pair[0]);
                longest = longest.zip(back).map(|(a, b)| a.max(b));
            }
        }
        (falls, longest)
    }

    fn print(&self, name: &str, rule: &str) {
        let (falls, back) = self.falls();
        for (minute, limits) in self.limits.chunks(60).enumerate() {
            println!("LIMITS run={name} rule={rule} minute={minute} {limits:?}");
        }
        if let Some(error) = &self.error {
            println!("ERROR run={name} rule={rule} {error}");
        }
        println!(
            "RESULT run={name} rule={rule} seconds={:.1} done={} failed={} requests={} \
             retries={} throttled={} bytes={} falls={falls} back_after={} ended={}",
            self.seconds,
            self.done,
            self.failed,
            self.requests,
            self.retries,
            self.throttled,
            self.bytes,
            back.map_or("never".into(), |seconds| seconds.to_string()),
            self.ended.unwrap_or("itself"),
        );
    }
}

/// Runs the bursts on the scheduler with the defaults of the product, for so long at
/// most; `fixed` is a limit that never moves, `proxy` the port of a [`Relay`].
fn run(bursts: Vec<Burst>, fixed: Option<usize>, proxy: Option<u16>, most: Duration) -> Told {
    let http = HttpSettings::default();
    let mut environment = Vec::new();
    if let Some(port) = proxy {
        environment.push(("https_proxy", format!("http://127.0.0.1:{port}")));
    }
    // For a trial against a server of one's own (IO-16).
    if let Ok(roots) = std::env::var("SSL_CERT_FILE") {
        environment.push(("SSL_CERT_FILE", roots));
    }
    let client = HttpClient::new(&http, &Environment::from_pairs(environment)).unwrap();
    let start = Instant::now();
    let rule: Box<dyn Rule> = match fixed {
        Some(limit) => Box::new(Fixed(limit)),
        None => Box::new(Limit::new(&http, start)),
    };
    let scheduler = Arc::new(Scheduler::with_rule(
        Arc::new(client),
        &http.scheduler,
        Clock::System,
        Jitter::random(),
        rule,
    ));
    let mut told = Told::default();
    let mut readers = Vec::new();
    let mut bursts = bursts.into_iter().peekable();
    loop {
        let elapsed = start.elapsed();
        while let Some(burst) = bursts.next_if(|burst| burst.at <= elapsed) {
            let reads = burst.reads.iter().map(|(url, part)| {
                let url = Url::parse(url).unwrap();
                let source: Arc<dyn ByteSource> =
                    Arc::new(ScheduledObject::new(Arc::clone(&scheduler), url));
                match *part {
                    Part::Head(bytes, kind) => BatchRead::range(source, 0..bytes, kind),
                    Part::Whole => BatchRead::whole(source, ReadKind::Points, 64 * KIB * KIB),
                }
            });
            let batch = Batch::new(reads);
            readers.push(thread::spawn(move || {
                let (mut done, mut failed, mut first) = (0, 0, None);
                for (_, read) in batch {
                    match read {
                        Ok(_) => done += 1,
                        Err(error) => {
                            failed += 1;
                            first.get_or_insert_with(|| error.to_string());
                        }
                    }
                }
                (done, failed, first)
            }));
        }
        if elapsed.as_secs() as usize > told.limits.len() {
            told.limits.push(scheduler.limit());
        }
        if bursts.peek().is_none() && readers.iter().all(thread::JoinHandle::is_finished) {
            break;
        }
        let total = scheduler.counts().total;
        if total.points.bytes + total.metadata.bytes > MOST {
            told.ended = Some("its-bytes");
        } else if elapsed > most {
            told.ended = Some("its-time");
        }
        if told.ended.is_some() {
            scheduler.cancel();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    told.seconds = start.elapsed().as_secs_f64();
    for reader in readers {
        let (done, failed, error) = reader.join().unwrap();
        told.error = told.error.or(error);
        told.done += done;
        told.failed += failed;
    }
    let total = scheduler.counts().total;
    for counts in [total.points, total.metadata] {
        told.requests += counts.requests;
        told.bytes += counts.bytes;
        told.retries += counts.retries;
        told.throttled += counts.throttled;
    }
    scheduler.shared.client.shutdown();
    told
}

/// A link of its own: a proxy on this machine that opens tunnels (IO-16) and gives
/// what comes back no faster than its rate, all connections together, and nothing in
/// the first seconds of each period when it stops.
struct Relay {
    port: u16,
}

/// When the link has carried what it was given so far.
struct Link {
    rate: f64,
    /// The seconds that it stops, and of which period.
    stops: Option<(f64, f64)>,
    start: Instant,
    free: Mutex<f64>,
}

impl Link {
    /// Waits until the link has carried so many bytes more.
    fn carry(&self, bytes: usize) {
        let until = {
            let mut free = self.free.lock().unwrap();
            let mut at = free.max(self.start.elapsed().as_secs_f64());
            if let Some((stop, period)) = self.stops
                && at % period < stop
            {
                at += stop - at % period;
            }
            *free = at + bytes as f64 / self.rate;
            *free
        };
        let until = self.start + Duration::from_secs_f64(until);
        thread::sleep(until.saturating_duration_since(Instant::now()));
    }
}

impl Relay {
    fn start(rate: f64, stops: Option<(f64, f64)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let link = Arc::new(Link {
            rate,
            stops,
            start: Instant::now(),
            free: Mutex::new(0.0),
        });
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let link = Arc::clone(&link);
                // A tunnel that fails is a connection that is lost.
                thread::spawn(move || tunnel(client, &link));
            }
        });
        Self { port }
    }
}

fn tunnel(mut client: TcpStream, link: &Link) -> std::io::Result<()> {
    let (mut head, mut byte) = (Vec::new(), [0_u8]);
    while !head.ends_with(b"\r\n\r\n") && head.len() < 8192 {
        client.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let Some(host) = head
        .strip_prefix("CONNECT ")
        .and_then(|rest| rest.split(' ').next())
    else {
        return client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n");
    };
    let mut server = TcpStream::connect(host)?;
    client.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
    let (mut from, mut to) = (client.try_clone()?, server.try_clone()?);
    thread::spawn(move || {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Both);
    });
    let mut piece = [0_u8; 4096];
    loop {
        let read = server.read(&mut piece)?;
        if read == 0 {
            return client.shutdown(Shutdown::Both);
        }
        link.carry(read);
        client.write_all(&piece[..read])?;
    }
}

/// `count` reads, each of another tile as long as there are any.
fn reads(tiles: &[String], from: usize, count: usize, part: Part) -> Vec<(String, Part)> {
    let tiles = tiles.iter().cycle().skip(from % tiles.len());
    tiles.take(count).map(|url| (url.clone(), part)).collect()
}

/// Headers and whole tiles in turn, some of the one for each of the other.
fn mixed(tiles: &[String], whole: usize, headers: usize) -> Vec<Burst> {
    let head = Part::Head(16 * KIB, ReadKind::Metadata);
    let mut all = Vec::new();
    for i in 0..whole {
        all.extend(reads(tiles, i, 1, Part::Whole));
        all.extend(reads(tiles, whole + i * headers, headers, head));
    }
    vec![Burst {
        at: Duration::ZERO,
        reads: all,
    }]
}

#[test]
#[ignore = "asks a public server for up to 600 MB: tools/bench/hosts.py"]
fn run_against_a_host() {
    let of = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let tiles = std::fs::read_to_string(of("HOST_TILES")).unwrap();
    let tiles: Vec<String> = tiles.lines().map(str::to_owned).collect();
    assert!(tiles.len() >= 200, "a burst asks for each tile once");
    let once = |reads| {
        let at = Duration::ZERO;
        vec![Burst { at, reads }]
    };
    let minutes = |minutes: u64| Duration::from_secs(60 * minutes);
    let name = of("HOST_RUN");
    match name.as_str() {
        // Every 10 seconds 150 reads of 8 KiB, more than may be in flight: the limit is
        // asked for all the time, and an hour is 54,000 requests and 440 MB.
        "long" => {
            let seconds = of("HOST_SECONDS").parse::<u64>().unwrap();
            let bursts = (0..seconds / 10).map(|n| Burst {
                at: Duration::from_secs(10 * n),
                reads: reads(
                    &tiles,
                    n as usize * 150,
                    150,
                    Part::Head(8 * KIB, ReadKind::Points),
                ),
            });
            let most = Duration::from_secs(seconds) + minutes(5);
            run(bursts.collect(), None, None, most).print(&name, "product");
        }
        // As the headers of a catalog of 3,000 files, or of as many as there are tiles,
        // since a second read of one would take no request; beside limits that never move.
        "headers" => {
            for fixed in [None, Some(32), Some(64)] {
                let head = Part::Head(16 * KIB, ReadKind::Metadata);
                let told = run(
                    once(reads(&tiles, 0, tiles.len().min(3000), head)),
                    fixed,
                    None,
                    minutes(5),
                );
                let rule = fixed.map_or("product".into(), |limit| format!("fixed-{limit}"));
                told.print(&name, &rule);
            }
        }
        // 256 KiB a second, for all.
        "slow" => {
            let relay = Relay::start(256.0 * KIB as f64, None);
            run(mixed(&tiles, 60, 2), None, Some(relay.port), minutes(10)).print(&name, "product");
        }
        // 2 MiB a second, and nothing for 8 seconds of each 20.
        "stops" => {
            let relay = Relay::start(2048.0 * KIB as f64, Some((8.0, 20.0)));
            run(mixed(&tiles, 100, 2), None, Some(relay.port), minutes(10)).print(&name, "product");
        }
        // One object in five is not there: 200 reads fail, and no failure is one of the
        // server.
        "absent" => {
            let mut all = reads(&tiles, 0, 1000, Part::Head(8 * KIB, ReadKind::Points));
            all.iter_mut()
                .step_by(5)
                .for_each(|(url, _)| *url += ".absent");
            run(once(all), None, None, minutes(5)).print(&name, "product");
        }
        other => panic!("no run {other}"),
    }
}
