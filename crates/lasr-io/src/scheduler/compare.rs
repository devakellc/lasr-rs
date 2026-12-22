//! The comparison of rules for the limit of requests in flight of P1-5c
//! (OQ-38, D49): the same workloads run in a simulation of the scheduler's
//! rules (`simulate`) and on the real scheduler, its client and its threads
//! against the test server (`measure`), with the defaults of the product.
//!
//! Both print one line per run. They are ignored tests, for the table on
//! which the owner decides:
//!
//! ```text
//! CASES='600 tiles;bursts' RULES='E;F' cargo test --release -p lasr-io --lib \
//!     scheduler::compare::simulated -- --ignored --nocapture
//! ```
//!
//! `measured` takes the same variables, and `RUNS` for the runs of each and
//! `GIVE_UP` for the seconds after which a run is stopped. `CASES` holds
//! parts of names; without it every workload runs. `drawn 7` is workload 7 of
//! those that `searched` draws.
//!
//! The simulation is a fluid model in steps of 50 ms: the capacity of a host
//! is shared among the bodies that flow from it, each taking at most a rate
//! of its own. The test server is the same model made of threads and
//! sockets: it grants bytes at those rates. What neither has is a network:
//! no round trips, no window that opens slowly, no loss, no other traffic.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::candidates::{Fixed, Grown, Probe, Unprobed};
use super::clock::Clock;
use super::core::{Core, Gate, Job, Outcome};
use super::limit::{Attempt, Limit, Rule};
use super::retry::Jitter;
use super::{ScheduledObject, Scheduler, Tracks};
use crate::batch::{Batch, BatchRead, ReadKind};
use crate::env::Environment;
use crate::error::Failure;
use crate::http::test_server::{Fault, Shape, TestServer};
use crate::http::{HttpClient, RateGuard};
use crate::location::Url;
use crate::settings::HttpSettings;
use crate::source::ByteSource;

const KIB: f64 = 1024.0;
/// What one request receives per second at most, as on the host of P0-6.
const PER_REQUEST: f64 = 800e3;

/// How the capacity of a host varies.
#[derive(Clone, Copy, Debug)]
enum Vary {
    Steady,
    /// Below and above by this share, a second each in turn.
    Alternate(f64),
    /// Another factor each second, drawn between the two.
    Random(f64, u64),
    /// From this time on, this capacity.
    Falls(f64, f64),
    /// Nothing for the last `.1` seconds of every `.0`.
    Blips(f64, f64),
}

/// A host, and its link.
#[derive(Clone, Debug)]
struct Host {
    /// Seconds to the headers of an answer.
    headers: f64,
    /// Bytes per second in all, and how they vary.
    capacity: f64,
    vary: Vary,
    /// Bytes per second of one request.
    per_request: f64,
    /// When not 0, the seconds the server takes for each request, one after
    /// the other.
    each: f64,
    /// Requests answered at once; one more is answered 503.
    at_most: usize,
    /// Requests taken in a second, by the clock; the others are answered 503.
    per_second: usize,
    /// The first requests answered 503.
    wave: usize,
    /// Bodies take shares of the capacity between 1 and this.
    unfair: f64,
}

impl Host {
    fn at(headers: f64) -> Self {
        Self {
            headers,
            capacity: f64::INFINITY,
            vary: Vary::Steady,
            per_request: PER_REQUEST,
            each: 0.0,
            at_most: usize::MAX,
            per_second: usize::MAX,
            wave: 0,
            unfair: 1.0,
        }
    }

    fn link(headers: f64, capacity: f64, vary: Vary) -> Self {
        Self {
            capacity,
            vary,
            ..Self::at(headers)
        }
    }

    fn capacity_at(&self, second: f64) -> f64 {
        match self.vary {
            Vary::Steady => self.capacity,
            Vary::Alternate(by) if (second as u64).is_multiple_of(2) => self.capacity * (1.0 - by),
            Vary::Alternate(by) => self.capacity * (1.0 + by),
            Vary::Random(by, seed) => {
                self.capacity * (1.0 + by * (2.0 * noise(seed, second as u64) - 1.0))
            }
            Vary::Falls(when, to) if second >= when => to,
            Vary::Falls(..) => self.capacity,
            Vary::Blips(every, gap) if second % every >= every - gap => 0.0,
            Vary::Blips(..) => self.capacity,
        }
    }
}

/// A number in [0, 1) for `at`, from `seed` (SplitMix64).
fn noise(seed: u64, at: u64) -> f64 {
    let mut z = seed
        .wrapping_mul(0xd134_2543_de82_ef95)
        .wrapping_add((at + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// What is odd about a read.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Quirk {
    None,
    /// Its first attempt gives headers and 5 bytes, then nothing.
    Stalls,
    /// Its body comes at this rate, whatever the link.
    Slow(f64),
    /// No attempt is ever answered.
    Dead,
}

#[derive(Clone, Copy, Debug)]
struct Read {
    at: f64,
    host: usize,
    size: u64,
    quirk: Quirk,
}

#[derive(Clone, Debug)]
struct Workload {
    name: String,
    hosts: Vec<Host>,
    reads: Vec<Read>,
}

/// What a run gave.
#[derive(Clone, Debug, Default)]
struct Outturn {
    done: usize,
    failed: usize,
    /// From the first read handed over to the last that ended, in seconds.
    seconds: f64,
    throttled: u64,
    /// Attempts that failed otherwise: cut, timed out or lost.
    cut: u64,
    /// Requests in flight, on average over the run and at most.
    mean: f64,
    peak: usize,
    /// The limit at the end of each second.
    limits: Vec<usize>,
    given_up: bool,
}

/// The rules, by the names of the table.
const RULES: [&str; 12] = [
    "A", "E", "F", "F'", "G", "G'", "N", "H", "K", "8", "16", "64",
];

fn rule(name: &str, http: &HttpSettings, now: Instant) -> Box<dyn Rule> {
    let settings = &http.scheduler;
    let min = http.cut_rate();
    match name {
        "A" => Box::new(Grown::new(settings, now)),
        "E" => Box::new(Limit::new(settings, min, now)),
        "F" => Box::new(Probe::flowing(settings, min, now)),
        "F'" => Box::new(Probe::flowing(settings, min, now).patient()),
        "G" => Box::new(Probe::starved(settings, min, now)),
        "G'" => Box::new(Probe::starved(settings, min, now).patient()),
        "N" => Box::new(Unprobed::starved(settings, min, now)),
        "H" => Box::new(Unprobed::margin(settings, min, now)),
        "H-1" => Box::new(Unprobed::margin(settings, min, now).without(1)),
        "H-2" => Box::new(Unprobed::margin(settings, min, now).without(2)),
        "H-3" => Box::new(Unprobed::margin(settings, min, now).without(3)),
        "H-4" => Box::new(Unprobed::margin(settings, min, now).without(4)),
        "K" => Box::new(Unprobed::uncapped(settings, now)),
        fixed => Box::new(Fixed(fixed.parse().expect("a rule or a fixed limit"))),
    }
}

/// An attempt in flight in the simulation.
struct Flight {
    id: u64,
    job: Job<usize>,
    started: u64,
    /// The step at which its headers arrive.
    body_from: u64,
    received: f64,
    /// The step of its last byte, or of its headers.
    last: u64,
    guard: Option<RateGuard>,
    refused: bool,
    stalls: bool,
    weight: f64,
}

const STEP: f64 = 0.05;

/// Runs `work` under `name` in the simulation, for `horizon` seconds at most.
fn simulate(work: &Workload, name: &str, horizon: f64) -> Outturn {
    let http = HttpSettings::default();
    let start = Instant::now();
    let at = |step: u64| start + Duration::from_millis(step * 50);
    let steps = |seconds: f64| (seconds / STEP - 1e-6).ceil().max(0.0) as u64;
    let names: Vec<Arc<str>> = (0..work.hosts.len())
        .map(|i| Arc::from(format!("{i}:1")))
        .collect();
    let mut core: Core<usize> = Core::with_rule(&http.scheduler, rule(name, &http, start));
    let mut queue: Vec<(u64, usize)> = work
        .reads
        .iter()
        .enumerate()
        .map(|(i, read)| (steps(read.at), i))
        .collect();
    queue.sort_unstable();
    queue.reverse();
    let first = queue.last().map_or(0, |(when, _)| *when);
    let mut flights: Vec<Flight> = Vec::new();
    let mut gone: Vec<Attempt> = Vec::new();
    let mut waves: Vec<usize> = work.hosts.iter().map(|host| host.wave).collect();
    let mut slots = vec![0.0f64; work.hosts.len()];
    let mut taken = vec![(0u64, 0usize); work.hosts.len()];
    let mut stalled = vec![false; work.reads.len()];
    let mut out = Outturn::default();
    let (mut ids, mut draws, mut step, mut busy) = (0u64, 0u64, 0u64, 0.0);
    while out.done + out.failed < work.reads.len() {
        if step as f64 * STEP > horizon {
            out.given_up = true;
            break;
        }
        let now = at(step);
        while queue.last().is_some_and(|(when, _)| *when <= step) {
            if let Some((_, read)) = queue.pop() {
                let host = Arc::clone(&names[work.reads[read].host]);
                core.submit(now, host, ReadKind::Points, read);
            }
        }
        let shown: Vec<Attempt> = flights
            .iter()
            .map(|flight| Attempt {
                id: flight.id,
                started: at(flight.started),
                body: (flight.body_from <= step).then(|| at(flight.body_from)),
                bytes: flight.received as u64,
            })
            .collect();
        core.attempts(now, &shown, &std::mem::take(&mut gone));
        while let Some(job) = core.start(now, |_| Gate::Start) {
            let read = work.reads[job.data];
            let host = &work.hosts[read.host];
            let on_host = flights
                .iter()
                .filter(|flight| work.reads[flight.job.data].host == read.host)
                .count();
            let mut refused = on_host + 1 > host.at_most;
            if taken[read.host].0 != step / 20 {
                taken[read.host] = (step / 20, 0);
            }
            taken[read.host].1 += 1;
            refused |= taken[read.host].1 > host.per_second;
            if waves[read.host] > 0 {
                waves[read.host] -= 1;
                refused = true;
            }
            let mut wait = host.headers;
            if host.each > 0.0 {
                let time = step as f64 * STEP;
                slots[read.host] = slots[read.host].max(time) + host.each;
                wait += slots[read.host] - time;
            }
            let stalls = read.quirk == Quirk::Stalls && !stalled[job.data];
            stalled[job.data] |= stalls;
            let body_from = if read.quirk == Quirk::Dead {
                u64::MAX
            } else {
                step + steps(wait)
            };
            ids += 1;
            flights.push(Flight {
                id: ids,
                job,
                started: step,
                body_from,
                received: 0.0,
                last: step,
                guard: None,
                refused,
                stalls,
                weight: 1.0 + (host.unfair - 1.0) * noise(99, ids),
            });
        }
        busy += flights.len() as f64 * STEP;
        out.peak = out.peak.max(flights.len());
        let mut weights = vec![0.0; work.hosts.len()];
        for flight in &flights {
            let read = &work.reads[flight.job.data];
            if flight.body_from <= step
                && !flight.refused
                && !flight.stalls
                && read.quirk == Quirk::None
            {
                weights[read.host] += flight.weight;
            }
        }
        let then = at(step + 1);
        let mut ended = Vec::new();
        for (i, flight) in flights.iter_mut().enumerate() {
            if flight.body_from > step {
                // The headers must arrive within 30 s (D33).
                if (step - flight.started) as f64 * STEP >= http.headers_timeout.as_secs_f64() {
                    ended.push((i, Err(Failure::Timeout)));
                }
                continue;
            }
            if flight.refused {
                ended.push((i, Err(Failure::Throttled)));
                continue;
            }
            let read = &work.reads[flight.job.data];
            let host = &work.hosts[read.host];
            let rate = match read.quirk {
                Quirk::Slow(rate) => rate,
                _ if flight.stalls => 0.0,
                _ => (host.capacity_at(step as f64 * STEP) * flight.weight / weights[read.host])
                    .min(host.per_request),
            };
            let guard = flight.guard.get_or_insert_with(|| {
                flight.last = step;
                RateGuard::new(http.min_body_rate, http.body_rate_window, now)
            });
            let before = flight.received as u64;
            flight.received = (flight.received + rate * STEP).min(read.size as f64);
            let bytes = flight.received as u64 - before;
            core.add_bytes(bytes);
            if bytes > 0 {
                flight.last = step;
            }
            let idle = (step - flight.last) as f64 * STEP >= http.read_timeout.as_secs_f64();
            if flight.received >= read.size as f64 {
                ended.push((i, Ok(())));
            } else if idle || !guard.record(bytes, then) {
                ended.push((i, Err(Failure::Timeout)));
            }
        }
        for (i, result) in ended.into_iter().rev() {
            let flight = flights.swap_remove(i);
            gone.push(Attempt {
                id: flight.id,
                started: at(flight.started),
                body: (flight.body_from <= step).then(|| at(flight.body_from)),
                bytes: flight.received as u64,
            });
            match result {
                Err(Failure::Throttled) => out.throttled += 1,
                Err(_) => out.cut += 1,
                Ok(()) => {}
            }
            draws += 1;
            // Ended before the end of the step, so in the interval it is in.
            let when = then - Duration::from_millis(1);
            match core.finished(when, flight.job, result, || 0.5 + noise(5, draws)) {
                Outcome::Done(_) => out.done += 1,
                Outcome::Failed { .. } => out.failed += 1,
                Outcome::Retry(_) => {}
            }
        }
        step += 1;
        if step.is_multiple_of(20) {
            out.limits.push(core.limit());
        }
    }
    out.seconds = (step - first.min(step)) as f64 * STEP;
    out.mean = busy / out.seconds.max(STEP);
    out
}

/// Runs `work` under `name` on the real scheduler, with the defaults of the
/// product, against one test server for each host.
fn measure(work: &Workload, name: &str, give_up: f64) -> Outturn {
    let http = HttpSettings::default();
    let servers: Vec<Arc<TestServer>> = work
        .hosts
        .iter()
        .map(|_| Arc::new(TestServer::start()))
        .collect();
    let stop = Arc::new(AtomicBool::new(false));
    for (i, (host, server)) in work.hosts.iter().zip(&servers).enumerate() {
        server.shape(Shape {
            delay: Duration::from_secs_f64(host.headers),
            each: Duration::from_secs_f64(host.each),
            at_most: (host.at_most < usize::MAX).then_some(host.at_most),
            per_second: (host.per_second < usize::MAX).then_some(host.per_second),
        });
        server.faults_any(vec![Fault::Status(503); host.wave]);
        // Small bodies take no time at the rate of one request.
        let large = work.reads.iter().any(|r| r.host == i && r.size >= 50_000);
        if host.capacity.is_finite() || large {
            server.limit_rate();
        }
    }
    let mut paths = Vec::new();
    for (i, read) in work.reads.iter().enumerate() {
        let server = &servers[read.host];
        let path = match read.quirk {
            Quirk::None => format!("/s/{}", read.size),
            _ => format!("/q/{i}"),
        };
        if !paths.contains(&(read.host, path.clone())) || read.quirk != Quirk::None {
            server.put(&path, vec![7u8; read.size as usize]);
        }
        match read.quirk {
            Quirk::None => {}
            Quirk::Stalls => server.faults(&path, [Fault::StallBody(5)]),
            Quirk::Slow(rate) => server.faults(
                &path,
                vec![Fault::TrickleBody(Duration::from_secs_f64(1.0 / rate)); 6],
            ),
            Quirk::Dead => server.faults(&path, vec![Fault::Stall; 6]),
        }
        paths.push((read.host, path));
    }
    let client = Arc::new(HttpClient::new(&http, &Environment::default()).unwrap());
    let start = Instant::now();
    let scheduler = Arc::new(Scheduler::with_rule(
        client,
        &http.scheduler,
        Clock::System,
        Jitter::random(),
        rule(name, &http, start),
    ));
    *scheduler
        .shared
        .tracks
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(Tracks::default());
    let links: Vec<_> = work
        .hosts
        .iter()
        .zip(&servers)
        .map(|(host, server)| {
            let (host, server, stop) = (host.clone(), Arc::clone(server), Arc::clone(&stop));
            thread::spawn(move || carry(&host, &server, start, &stop))
        })
        .collect();

    // The reads of each time are handed over together.
    let mut batches: BTreeMap<u64, Vec<BatchRead>> = BTreeMap::new();
    for (read, (host, path)) in work.reads.iter().zip(&paths) {
        let url = Url::parse(&servers[*host].url(path)).unwrap();
        let source: Arc<dyn ByteSource> =
            Arc::new(ScheduledObject::new(Arc::clone(&scheduler), url));
        batches
            .entry((read.at * 1000.0) as u64)
            .or_default()
            .push(BatchRead::range(source, 0..read.size, ReadKind::Points));
    }
    let first = batches.keys().next().copied().unwrap_or(0);
    let mut out = Outturn::default();
    let mut readers = Vec::new();
    let (mut busy, mut samples) = (0usize, 0usize);
    let mut batches = batches.into_iter().peekable();
    loop {
        let elapsed = start.elapsed();
        while let Some((_, reads)) =
            batches.next_if(|(when, _)| Duration::from_millis(*when) <= elapsed)
        {
            let batch = Batch::new(reads);
            readers.push(thread::spawn(move || {
                let mut results = [0usize; 2];
                for (_, read) in batch {
                    results[usize::from(read.is_err())] += 1;
                }
                (results, Instant::now())
            }));
        }
        if elapsed.as_millis() as u64 >= first {
            let in_flight = scheduler.in_flight();
            busy += in_flight;
            samples += 1;
            out.peak = out.peak.max(in_flight);
        }
        if elapsed.as_secs() as usize > out.limits.len() {
            out.limits.push(scheduler.limit());
        }
        if batches.peek().is_none() && readers.iter().all(thread::JoinHandle::is_finished) {
            break;
        }
        if elapsed.as_secs_f64() > give_up {
            out.given_up = true;
            scheduler.cancel();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let counts = scheduler.counts().total.points;
    out.throttled = counts.throttled;
    let mut end = start;
    for reader in readers {
        let ([done, failed], when) = reader.join().unwrap();
        out.done += done;
        out.failed += failed;
        end = end.max(when);
    }
    out.cut = (counts.requests as usize - out.done) as u64
        - out
            .throttled
            .min((counts.requests as usize - out.done) as u64);
    out.seconds = (end - start).as_secs_f64() - first as f64 / 1000.0;
    out.mean = busy as f64 / samples.max(1) as f64;
    stop.store(true, Ordering::Relaxed);
    for link in links {
        link.join().unwrap();
    }
    scheduler.shared.client.shutdown();
    out
}

/// Grants the bodies of a server the bytes that the link of its host
/// carries, until told to stop.
fn carry(host: &Host, server: &TestServer, start: Instant, stop: &AtomicBool) {
    let every = Duration::from_millis(if host.capacity < 1e6 { 100 } else { 10 });
    let mut last = Instant::now();
    let mut left = 0.0;
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(every);
        let now = Instant::now();
        let seconds = (now - last).as_secs_f64();
        last = now;
        let each = (host.per_request * seconds) as u64;
        let link = host.capacity.is_finite().then(|| {
            left += host.capacity_at((now - start).as_secs_f64()) * seconds;
            let whole = left.floor();
            left -= whole;
            whole as u64
        });
        if server.waiting() > 0 {
            server.grant(each, link);
        }
    }
}

/// `count` reads of `size` bytes, handed over at `at`.
fn many(count: usize, size: u64, at: f64) -> Vec<Read> {
    let read = Read {
        at,
        host: 0,
        size,
        quirk: Quirk::None,
    };
    vec![read; count]
}

/// The same with sizes 20 % below and above, spread evenly.
fn spread(count: usize, size: u64, at: f64) -> Vec<Read> {
    let mut reads = many(count, size, at);
    for (i, read) in reads.iter_mut().enumerate() {
        read.size = (size as f64 * (((i as f64 * 0.618_034) % 1.0) * 0.4 + 0.8)) as u64;
    }
    reads
}

/// `few` spread evenly among `reads`, the first of them first.
fn among(few: Vec<Read>, reads: Vec<Read>) -> Vec<Read> {
    let every = (reads.len() / few.len().max(1)).max(1);
    let mut few = few.into_iter();
    let mut mixed = Vec::new();
    for (i, read) in reads.into_iter().enumerate() {
        if i.is_multiple_of(every) {
            mixed.extend(few.next());
        }
        mixed.push(read);
    }
    mixed.extend(few);
    mixed
}

fn odd(count: usize, host: usize, size: u64, quirk: Quirk) -> Vec<Read> {
    let read = Read {
        at: 0.0,
        host,
        size,
        quirk,
    };
    vec![read; count]
}

/// Every workload. The numbers in brackets at the start of a name group
/// them: 1 the cases of OQ-37, 2 latency, 3 phases and bursts, 4 mixtures,
/// 5 slow links, 6 servers that refuse or queue, 7 links that fail.
fn workloads() -> Vec<Workload> {
    let mut all = Vec::new();
    let mut add = |name: String, hosts: Vec<Host>, reads: Vec<Read>| {
        all.push(Workload { name, hosts, reads });
    };
    let fast = Host::at(0.28);
    let quick = Host::at(0.02);

    // The 15 cases of OQ-37.
    add(
        "[1] fast, 3000 tiles".into(),
        vec![fast.clone()],
        spread(3000, 250_000, 0.0),
    );
    add(
        "[1] 10 MB/s in all, 3000 tiles".into(),
        vec![Host::link(0.28, 10e6, Vary::Steady)],
        spread(3000, 250_000, 0.0),
    );
    add(
        "[1] wave of 8 503s, 1200 of 10 KB".into(),
        vec![Host {
            wave: 8,
            ..quick.clone()
        }],
        spread(1200, 10_000, 0.0),
    );
    add(
        "[1] 503 above 20, 3000 of 10 KB".into(),
        vec![Host {
            at_most: 20,
            ..quick.clone()
        }],
        spread(3000, 10_000, 0.0),
    );
    add(
        "[1] bursts of 40 every 2 s".into(),
        vec![quick.clone()],
        (0..10)
            .flat_map(|i| spread(40, 10_000, 2.0 * f64::from(i)))
            .collect(),
    );
    for (vary, text) in [
        (Vary::Steady, "steady"),
        (Vary::Alternate(0.1), "±10 % in turn"),
        (Vary::Alternate(0.3), "±30 % in turn"),
    ] {
        for kib in [4.0, 16.0, 64.0] {
            add(
                format!("[1] {kib} KiB/s {text}, 40 tiles"),
                vec![Host::link(0.3, kib * KIB, vary)],
                spread(40, 200 << 10, 0.0),
            );
        }
    }
    add(
        "[1] 40 MB/s, 32 KiB/s from 10 s, 2000 tiles".into(),
        vec![Host::link(0.28, 40e6, Vary::Falls(10.0, 32.0 * KIB))],
        spread(2000, 250_000, 0.0),
    );

    // Latency.
    for headers in [0.02, 0.1, 0.28, 1.5, 3.0] {
        add(
            format!("[2] 2000 of 375 B, headers {headers} s"),
            vec![Host::at(headers)],
            many(2000, 375, 0.0),
        );
    }
    for headers in [0.28, 0.7, 1.5, 3.0] {
        add(
            format!("[2] 600 tiles, headers {headers} s"),
            vec![Host::at(headers)],
            many(600, 250_000, 0.0),
        );
    }
    add(
        "[2] 200 of 8 MiB, headers 0.28 s".into(),
        vec![fast.clone()],
        many(200, 8 << 20, 0.0),
    );

    // Phases and bursts.
    for i in 0..20 {
        add(
            format!("[3] 200 tiles at phase {:.2} s", f64::from(i) * 0.05),
            vec![fast.clone()],
            many(200, 250_000, f64::from(i) * 0.05),
        );
    }
    add(
        "[3] 20 bursts of 200 tiles every 10.35 s".into(),
        vec![fast.clone()],
        (0..20)
            .flat_map(|i| many(200, 250_000, 10.35 * f64::from(i)))
            .collect(),
    );
    add(
        "[3] 30 bursts of 100 of 375 B every 1.35 s".into(),
        vec![fast.clone()],
        (0..30)
            .flat_map(|i| many(100, 375, 1.35 * f64::from(i)))
            .collect(),
    );

    // Mixtures.
    add(
        "[4] 1 body at 5 KB/s among 2000 of 375 B".into(),
        vec![fast.clone()],
        among(odd(1, 0, 500_000, Quirk::Slow(5e3)), many(2000, 375, 0.0)),
    );
    add(
        "[4] 1 body at 1.2 KB/s among 2000 of 375 B".into(),
        vec![fast.clone()],
        among(odd(1, 0, 120_000, Quirk::Slow(1.2e3)), many(2000, 375, 0.0)),
    );
    for stalled in [1, 4, 8] {
        let mut reads = odd(stalled, 0, 40_000, Quirk::Stalls);
        reads.extend(many(2000, 375, 0.0));
        add(
            format!("[4] {stalled} stalled first, then 2000 of 375 B"),
            vec![fast.clone()],
            reads,
        );
    }
    let mut reads = odd(4, 1, 375, Quirk::Dead);
    reads.extend(many(2000, 375, 0.0));
    add(
        "[4] 4 reads of a dead host first, then 2000 of 375 B".into(),
        vec![fast.clone(), fast.clone()],
        reads,
    );
    let mut slow = spread(20, 200 << 10, 0.0);
    for read in &mut slow {
        read.host = 1;
    }
    add(
        "[4] 20 tiles of a 16 KiB/s host among 2000 tiles".into(),
        vec![fast.clone(), Host::link(0.28, 16.0 * KIB, Vary::Steady)],
        among(slow.clone(), many(2000, 250_000, 0.0)),
    );
    add(
        "[4] 20 tiles of a 16 KiB/s host among 2000 of 375 B".into(),
        vec![fast.clone(), Host::link(0.28, 16.0 * KIB, Vary::Steady)],
        among(slow, many(2000, 375, 0.0)),
    );

    // Slow links.
    for by in [0.1, 0.3, 0.6, 0.9] {
        for (kib, tiles) in [(4.0, 40), (16.0, 40), (32.0, 200)] {
            for seed in 1..=3 {
                add(
                    format!("[5] {kib} KiB/s ±{by} at random ({seed}), {tiles} tiles"),
                    vec![Host::link(0.3, kib * KIB, Vary::Random(by, seed))],
                    spread(tiles, 200 << 10, 0.0),
                );
            }
        }
    }
    for headers in [1.5, 3.0] {
        for kib in [4.0, 32.0] {
            add(
                format!("[5] {kib} KiB/s, headers {headers} s, 100 tiles"),
                vec![Host::link(headers, kib * KIB, Vary::Steady)],
                spread(100, 200 << 10, 0.0),
            );
        }
    }
    add(
        "[5] 16 KiB/s, 40 of 2 MiB".into(),
        vec![Host::link(0.3, 16.0 * KIB, Vary::Steady)],
        spread(40, 2 << 20, 0.0),
    );
    add(
        "[5] 1.5 KiB/s, 20 tiles".into(),
        vec![Host::link(0.3, 1.5 * KIB, Vary::Steady)],
        spread(20, 200 << 10, 0.0),
    );
    add(
        "[5] 32 KiB/s shared 1 to 5 by chance, 100 tiles".into(),
        vec![Host {
            unfair: 5.0,
            ..Host::link(0.3, 32.0 * KIB, Vary::Steady)
        }],
        spread(100, 200 << 10, 0.0),
    );
    add(
        "[5] 4 KiB/s, 2000 of 375 B".into(),
        vec![Host::link(0.3, 4.0 * KIB, Vary::Steady)],
        many(2000, 375, 0.0),
    );
    add(
        "[5] 16 KiB/s, 200 of 30 KB".into(),
        vec![Host::link(0.3, 16.0 * KIB, Vary::Steady)],
        spread(200, 30_000, 0.0),
    );
    add(
        "[5] 16 KiB/s, 500 of 375 B then 40 tiles".into(),
        vec![Host::link(0.3, 16.0 * KIB, Vary::Steady)],
        [many(500, 375, 0.0), spread(40, 200 << 10, 0.0)].concat(),
    );

    // Servers that refuse or queue.
    for most in [1, 2, 4, 6] {
        add(
            format!("[6] 503 above {most}, 1000 of 10 KB"),
            vec![Host {
                at_most: most,
                ..quick.clone()
            }],
            many(1000, 10_000, 0.0),
        );
    }
    for most in [2, 8, 20] {
        add(
            format!("[6] 503 above {most}, headers 0.28 s, 600 tiles"),
            vec![Host {
                at_most: most,
                ..fast.clone()
            }],
            many(600, 250_000, 0.0),
        );
    }
    for (each, reads) in [(0.02, 1000), (0.2, 400), (1.0, 200), (3.0, 60)] {
        add(
            format!("[6] one request at a time, {each} s each, {reads} of 375 B"),
            vec![Host {
                each,
                ..quick.clone()
            }],
            many(reads, 375, 0.0),
        );
    }

    for (most, size) in [(2, 8 << 20), (8, 8 << 20)] {
        add(
            format!("[6] 503 above {most}, headers 0.28 s, 60 of 8 MiB"),
            vec![Host {
                at_most: most,
                ..fast.clone()
            }],
            many(60, size, 0.0),
        );
    }
    add(
        "[6] 503 above 2, headers 3 s, 200 of 375 B".into(),
        vec![Host {
            at_most: 2,
            ..Host::at(3.0)
        }],
        many(200, 375, 0.0),
    );
    for per_second in [5, 50] {
        add(
            format!("[6] 503 above {per_second} requests a second, 1000 of 375 B"),
            vec![Host {
                per_second,
                ..quick.clone()
            }],
            many(1000, 375, 0.0),
        );
    }
    // Servers that give each request little, or late, however many there are.
    for kib in [1.5, 2.5, 5.0] {
        add(
            format!("[8] {kib} KiB/s for each request, 200 tiles"),
            vec![Host {
                per_request: kib * KIB,
                ..fast.clone()
            }],
            spread(200, 200 << 10, 0.0),
        );
    }
    for headers in [12.0, 20.0] {
        add(
            format!("[8] headers {headers} s, 600 of 375 B"),
            vec![Host::at(headers)],
            many(600, 375, 0.0),
        );
    }

    // Links that fail for a time.
    for (every, gap) in [(10.0, 1.5), (20.0, 5.0), (60.0, 20.0)] {
        add(
            format!("[7] 10 MB/s, nothing for {gap} s of every {every}, 1500 tiles"),
            vec![Host::link(0.28, 10e6, Vary::Blips(every, gap))],
            many(1500, 250_000, 0.0),
        );
    }
    add(
        "[7] 10 MB/s, nothing for 1.5 s of every 10, 100 of 8 MiB".into(),
        vec![Host::link(0.28, 10e6, Vary::Blips(10.0, 1.5))],
        many(100, 8 << 20, 0.0),
    );
    add(
        "[7] 10 MB/s, nothing for 3 s of every 6, 1500 tiles".into(),
        vec![Host::link(0.28, 10e6, Vary::Blips(6.0, 3.0))],
        many(1500, 250_000, 0.0),
    );
    add(
        "[7] 40 MB/s, 64 KiB/s from 10 s, 300 of 2 MiB".into(),
        vec![Host::link(0.28, 40e6, Vary::Falls(10.0, 64.0 * KIB))],
        many(300, 2 << 20, 0.0),
    );
    add(
        "[5] 4 KiB/s, 500 of 375 B then 100 tiles".into(),
        vec![Host::link(0.3, 4.0 * KIB, Vary::Steady)],
        [many(500, 375, 0.0), spread(100, 200 << 10, 0.0)].concat(),
    );
    add(
        "[5] 4 KiB/s, headers 0.02 s, 40 tiles".into(),
        vec![Host::link(0.02, 4.0 * KIB, Vary::Steady)],
        spread(40, 200 << 10, 0.0),
    );
    all
}

fn chosen() -> (Vec<Workload>, Vec<String>) {
    let list = |name: &str| -> Option<Vec<String>> {
        let value = std::env::var(name).ok()?;
        Some(value.split(';').map(str::to_string).collect())
    };
    let cases = list("CASES");
    // `drawn 7` is the workload of that number.
    let numbers = cases.iter().flatten().filter_map(|part| {
        let number = part.strip_prefix("drawn ")?;
        number.parse().ok().map(drawn)
    });
    let work = workloads()
        .into_iter()
        .chain(numbers)
        .filter(|work| {
            cases
                .as_ref()
                .is_none_or(|parts| parts.iter().any(|part| work.name.contains(part)))
        })
        .collect();
    let rules = list("RULES").unwrap_or_else(|| RULES.map(str::to_string).to_vec());
    (work, rules)
}

fn line(kind: &str, work: &Workload, name: &str, out: &Outturn) -> String {
    let limit = |second: usize| out.limits.get(second - 1).map_or(0, |limit| *limit);
    format!(
        "{kind}\t{}\t{name}\t{}\t{}\t{}\t{:.2}\t{}\t{}\t{:.1}\t{}\t{:?}",
        work.name,
        if out.given_up { "stopped" } else { "ended" },
        out.done,
        out.failed,
        out.seconds,
        out.throttled,
        out.cut,
        out.mean,
        out.peak,
        [1, 2, 5, 10, 30, 60].map(limit),
    )
}

/// Prints a line for each workload and rule, simulated.
#[test]
#[ignore = "prints the simulated part of the comparison of P1-5c"]
fn simulated() {
    let (work, rules) = chosen();
    for work in &work {
        for name in &rules {
            println!(
                "{}",
                line("SIM", work, name, &simulate(work, name, 40_000.0))
            );
        }
    }
}

/// Prints a line for each run of each workload and rule on the real
/// scheduler, with the load of the machine when it started.
#[test]
#[ignore = "takes the wall clock: the measured part of the comparison of P1-5c"]
fn measured() {
    let (work, rules) = chosen();
    let number = |name: &str, default: f64| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    for _ in 0..number("RUNS", 1.0) as usize {
        for work in &work {
            for name in &rules {
                // What else the machine does, where the system says.
                let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
                let load = load.split(' ').next().unwrap_or_default().to_string();
                let out = measure(work, name, number("GIVE_UP", 600.0));
                println!("{}\t{load}", line("REAL", work, name, &out));
            }
        }
    }
}

/// A workload drawn from `seed`: up to two hosts with any of the faults
/// above, and up to three groups of reads, no more than their links carry in
/// some 50 minutes.
fn drawn(seed: u64) -> Workload {
    let mut count = 0;
    let mut draw = || {
        count += 1;
        noise(seed ^ 0xa5a5, count)
    };
    let between = |x: f64, low: f64, high: f64| low * (high / low).powf(x);
    let mut hosts = Vec::new();
    for _ in 0..if draw() < 0.25 { 2 } else { 1 } {
        let mut host = Host::at(between(draw(), 0.02, 5.0));
        if draw() < 0.6 {
            host.capacity = between(draw(), 3.0 * KIB, 20e6);
        }
        host.vary = match (draw() * 8.0) as u64 {
            0 => Vary::Alternate(0.5 * draw()),
            1 | 2 => Vary::Random(draw(), seed),
            3 => Vary::Falls(20.0 * draw(), between(draw(), 4.0 * KIB, 1e6)),
            4 => {
                let every = between(draw(), 4.0, 60.0);
                Vary::Blips(every, every * 0.4 * draw())
            }
            _ => Vary::Steady,
        };
        if !host.capacity.is_finite() && !matches!(host.vary, Vary::Steady) {
            host.capacity = 40e6;
        }
        if draw() < 0.2 {
            host.per_request = between(draw(), 4.0 * KIB, 5e6);
        }
        if draw() < 0.12 {
            host.each = between(draw(), 0.01, 2.0);
        }
        if draw() < 0.2 {
            host.at_most = between(draw(), 2.0, 60.0) as usize;
        }
        if draw() < 0.1 {
            host.wave = (9.0 * draw()) as usize;
        }
        if draw() < 0.2 {
            host.unfair = 1.0 + 4.0 * draw();
        }
        hosts.push(host);
    }
    let mut reads: Vec<Read> = Vec::new();
    for group in 0..1 + (3.0 * draw()) as usize {
        let host = (draw() * hosts.len() as f64) as usize;
        let size = between(draw(), 300.0, 4e6);
        let least = match hosts[host].vary {
            Vary::Falls(_, to) => to,
            _ => hosts[host].capacity * 0.6,
        };
        let most = (3000.0 * least / size)
            .min(3000.0 / hosts[host].each.max(1e-9))
            .clamp(1.0, 1500.0);
        let count = between(draw(), 1.0, most) as usize;
        let at = if group == 0 { 0.0 } else { 20.0 * draw() };
        let mut some = spread(count.max(1), size as u64, at);
        for read in &mut some {
            read.host = host;
            read.quirk = match draw() {
                x if x < 0.002 => Quirk::Stalls,
                x if x < 0.004 => Quirk::Slow(3e3),
                _ => Quirk::None,
            };
        }
        reads.extend(some);
    }
    Workload {
        name: format!("drawn {seed}"),
        hosts,
        reads,
    }
}

/// Looks for the workloads that embarrass each rule: `SEEDS` workloads drawn
/// at random, from number `FROM`, each run in the simulation under every rule. Prints a line for
/// each run.
#[test]
#[ignore = "prints runs of workloads drawn at random, for P1-5c"]
fn searched() {
    let (_, rules) = chosen();
    let seeds: u64 = std::env::var("SEEDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    let from: u64 = std::env::var("FROM")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let next = std::sync::atomic::AtomicU64::new(from);
    thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= from + seeds {
                        break;
                    }
                    let work = drawn(seed);
                    for name in &rules {
                        let out = simulate(&work, name, 12_000.0);
                        println!("{}\t{}", line("DRAWN", &work, name, &out), work.reads.len());
                    }
                }
            });
        }
    });
}

/// Prints what a drawn workload is: `SEEDS` holds its number.
#[test]
#[ignore = "prints a workload drawn at random, for P1-5c"]
fn shown() {
    let seed = std::env::var("SEEDS").unwrap().parse().unwrap();
    let work = drawn(seed);
    println!("{:#?}", work.hosts);
    let mut groups: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for read in &work.reads {
        let key = format!("at {:.2} host {} {:?}", read.at, read.host, read.quirk);
        let group = groups.entry(key).or_default();
        group.0 += 1;
        group.1 += read.size;
    }
    println!("{groups:#?}");
}

fn named(name: &str) -> Workload {
    let work = workloads().into_iter().find(|work| work.name == name);
    work.unwrap_or_else(|| panic!("no workload {name}"))
}

/// The simulation of this module and that of `sim`, on which rule E was
/// chosen, agree: the second case that OQ-38 gave of the rule built took
/// 691 s there.
#[test]
fn the_flaw_of_rule_e_shows_here_too() {
    let out = simulate(&named("[2] 2000 of 375 B, headers 0.28 s"), "E", 1000.0);
    assert_eq!((out.done, out.failed, out.cut), (2000, 0, 0));
    assert!((680.0..700.0).contains(&out.seconds), "{}", out.seconds);
    assert_eq!(out.limits.last(), Some(&1));
}

/// What the comparison rests on, in brief, in the simulation: one workload
/// against each candidate, and H on all of them.
#[test]
fn what_embarrasses_each_candidate() {
    let run = |name: &str, rule: &str| simulate(&named(name), rule, 3000.0);
    // Headers later than an interval: F and G take back raises that no
    // request could have answered yet.
    let late = "[2] 2000 of 375 B, headers 1.5 s";
    // A link that stops for 1.5 s now and then: they come down to 1, and
    // patient ones climb back slowest.
    let gaps = "[7] 10 MB/s, nothing for 1.5 s of every 10, 1500 tiles";
    for (rule, name, least) in [
        ("F", late, 230.0),
        ("G", late, 230.0),
        ("F'", late, 220.0),
        ("F'", gaps, 580.0),
        ("G'", gaps, 580.0),
    ] {
        let out = run(name, rule);
        assert_eq!(out.failed, 0, "{rule} {name}");
        assert!(out.seconds > least, "{rule} {name}: {}", out.seconds);
    }
    assert!(run(late, "H").seconds < 60.0);
    assert!(run(gaps, "H").seconds < 50.0);
    // Growth that waits for no answer overruns a server that takes one
    // request at a time, and a slow link whose headers come late.
    for name in [
        "[6] one request at a time, 1 s each, 200 of 375 B",
        "[5] 32 KiB/s, headers 1.5 s, 100 tiles",
    ] {
        assert!(run(name, "N").failed > 50, "{name}");
        let out = run(name, "H");
        assert_eq!((out.failed, out.cut), (0, 0), "{name}");
    }
    let queue = "[6] one request at a time, 1 s each, 200 of 375 B";
    assert!(run(queue, "H-1").failed > 0);
    // Without any cap most reads of a slow link fail.
    assert!(run("[1] 16 KiB/s steady, 40 tiles", "K").failed > 30);
    // And H: a server that gives each request 1.5 KiB/s, however many there
    // are, is taken for a link that is full.
    let out = run("[8] 1.5 KiB/s for each request, 200 tiles", "H");
    assert!(out.given_up);
}

/// The measured half works: a small workload on the real scheduler, with a
/// server that refuses the first requests, a stalled body left out. Nothing
/// is said of time.
#[test]
fn a_small_workload_on_the_real_scheduler() {
    let host = Host {
        wave: 3,
        ..Host::link(0.02, 4e6, Vary::Steady)
    };
    let work = Workload {
        name: "small".into(),
        hosts: vec![host, Host::at(0.02)],
        reads: among(
            vec![
                Read {
                    host: 1,
                    ..many(1, 375, 0.0)[0]
                };
                10
            ],
            many(30, 20_000, 0.0),
        ),
    };
    for rule in ["E", "F'", "G", "H"] {
        let out = measure(&work, rule, 60.0);
        assert_eq!((out.done, out.failed), (40, 0), "{rule}");
        assert_eq!((out.throttled, out.cut), (3, 0), "{rule}");
        assert!(out.peak >= 1, "{rule}");
    }
}
