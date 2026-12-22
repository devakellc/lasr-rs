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
//! `LUCK` gives other requests the failures by chance. `measured` takes the
//! same variables, and `RUNS` for the runs of each and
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

use super::candidates::{Fixed, Grown, Probe, Tolerant, Unprobed};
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

/// How a request fails that a server does not answer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ill {
    /// 503, which halves the limit.
    Refused,
    /// 500, which does not.
    Broken,
    /// The connection is closed without an answer, which halves it.
    Lost,
}

impl Ill {
    fn failure(self) -> Failure {
        match self {
            Self::Refused => Failure::Throttled,
            Self::Broken => Failure::TransientStatus,
            Self::Lost => Failure::ConnectionLost,
        }
    }

    fn fault(self) -> Fault {
        match self {
            Self::Refused => Fault::Status(503),
            Self::Broken => Fault::Status(500),
            Self::Lost => Fault::Drop,
        }
    }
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
    /// Requests answered at once; one more fails, as `over` says.
    at_most: usize,
    over: Ill,
    /// Requests taken in a second, by the clock; the others are answered 503.
    per_second: usize,
    /// The share of requests that fail by chance, and how.
    at_random: f64,
    ill: Ill,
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
            over: Ill::Refused,
            at_random: 0.0,
            ill: Ill::Refused,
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

/// The rules of the table for the owner, by name. The others of `rule` run
/// when `RULES` names them.
const RULES: [&str; 11] = [
    "A", "H", "H-4", "H-4w", "H-4w+", "H-4w*", "G'", "G'w", "G'w+", "G'w*", "64",
];

fn rule(name: &str, http: &HttpSettings, now: Instant) -> Box<dyn Rule> {
    let settings = &http.scheduler;
    let min = http.cut_rate();
    // The variants that let a failure among many answers pass, `*` counting
    // those that do not halve the limit too.
    if let Some(name) = name.strip_suffix('*') {
        return Box::new(Tolerant::new(rule(name, http, now), settings).of_all());
    }
    if let Some(name) = name.strip_suffix('+') {
        return Box::new(Tolerant::new(rule(name, http, now), settings));
    }
    match name {
        "A" => Box::new(Grown::new(settings, now)),
        "E" => Box::new(Limit::new(settings, min, now)),
        "F" => Box::new(Probe::flowing(settings, min, now)),
        "F'" => Box::new(Probe::flowing(settings, min, now).patient()),
        "G" => Box::new(Probe::starved(settings, min, now)),
        "G'" => Box::new(Probe::starved(settings, min, now).patient()),
        "G'w" => Box::new(Probe::starved(settings, min, now).patient().windowed()),
        "H-4w" => Box::new(Unprobed::margin(settings, min, now).wary()),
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
    /// How it fails, when the server does not answer it.
    ill: Option<Failure>,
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
    let luck = luck();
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
                body: (flight.body_from <= step && flight.ill.is_none())
                    .then(|| at(flight.body_from)),
                bytes: flight.received as u64,
                ok: false,
                failed: None,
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
            let mut ill = (on_host + 1 > host.at_most).then(|| host.over.failure());
            draws += 1;
            if ill.is_none() && noise(17 + (luck << 32), draws) < host.at_random {
                ill = Some(host.ill.failure());
            }
            if taken[read.host].0 != step / 20 {
                taken[read.host] = (step / 20, 0);
            }
            taken[read.host].1 += 1;
            if taken[read.host].1 > host.per_second {
                ill = Some(Failure::Throttled);
            }
            if waves[read.host] > 0 {
                waves[read.host] -= 1;
                ill = Some(Failure::Throttled);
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
                ill,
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
                && flight.ill.is_none()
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
            if let Some(failure) = flight.ill {
                ended.push((i, Err(failure)));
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
                body: (flight.body_from <= step && flight.ill.is_none())
                    .then(|| at(flight.body_from)),
                bytes: flight.received as u64,
                ok: result.is_ok(),
                failed: result.err(),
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
            at_most: (host.at_most < usize::MAX).then(|| (host.at_most, host.over.fault())),
            luck: luck(),
            at_random: (host.at_random > 0.0).then(|| (host.at_random, host.ill.fault())),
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

    // What a remote catalog asks: 64 KiB of each file, for its header.
    for (count, headers) in [(3000, 0.28), (3000, 1.5), (300, 1.5)] {
        add(
            format!("[2] {count} headers of files, 64 KiB, headers {headers} s"),
            vec![Host::at(headers)],
            many(count, 64 << 10, 0.0),
        );
    }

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

    // Failures by chance, and servers that fail otherwise.
    for (share, text, ill, count, size) in [
        (0.003, "3 in 1000 answered 503", Ill::Refused, 8000, 375),
        (0.01, "1 in 100 answered 503", Ill::Refused, 3000, 250_000),
        (0.003, "3 in 1000 lost", Ill::Lost, 8000, 375),
        (0.0003, "3 in 10000 answered 503", Ill::Refused, 30_000, 375),
    ] {
        let what = if size == 375 { "of 375 B" } else { "tiles" };
        add(
            format!("[9] {text}, {count} {what}"),
            vec![Host {
                at_random: share,
                ill,
                ..fast.clone()
            }],
            many(count, size, 0.0),
        );
    }
    add(
        "[9] 500 above 20, 1500 tiles".into(),
        vec![Host {
            at_most: 20,
            over: Ill::Broken,
            ..fast.clone()
        }],
        many(1500, 250_000, 0.0),
    );
    add(
        "[9] 503 above 10, 3000 tiles".into(),
        vec![Host {
            at_most: 10,
            ..fast.clone()
        }],
        many(3000, 250_000, 0.0),
    );
    add(
        "[9] 503 above 50 requests a second, 5000 of 375 B".into(),
        vec![Host {
            per_second: 50,
            ..fast.clone()
        }],
        many(5000, 375, 0.0),
    );
    add(
        "[9] 16 KiB/s, 40 tiles among 400 of 375 B".into(),
        vec![Host::link(0.28, 16.0 * KIB, Vary::Steady)],
        among(spread(40, 200 << 10, 0.0), many(400, 375, 0.0)),
    );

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

/// `LUCK`: another number gives other requests the failures by chance.
fn luck() -> u64 {
    let luck = std::env::var("LUCK").ok();
    luck.and_then(|luck| luck.parse().ok()).unwrap_or(0)
}

fn chosen() -> (Vec<Workload>, Vec<String>) {
    let list = |name: &str| -> Option<Vec<String>> {
        let value = std::env::var(name).ok()?;
        Some(value.split(';').map(str::to_string).collect())
    };
    let cases = list("CASES").map(|cases| {
        // Without its letters: `drawn 7` is that workload.
        let bare = |case: String| case.split(" [").next().unwrap_or_default().to_string();
        let drawn = |case: &String| case.starts_with("drawn ");
        cases
            .into_iter()
            .map(|case| {
                if drawn(&case) {
                    bare(case) + " ["
                } else {
                    case
                }
            })
            .collect::<Vec<_>>()
    });
    // `drawn 7` is the workload of that number.
    let numbers = cases.iter().flatten().filter_map(|part| {
        let number = part.strip_prefix("drawn ")?.strip_suffix(" [")?;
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

/// A workload drawn from `seed`: one or two hosts with any of the faults
/// above, sometimes a dead one, and one to three groups of reads, one after
/// the other or interleaved, no more than their links carry in some 50
/// minutes. Its name holds a letter for what may move a rule: `s` for a link
/// under 64 KiB/s, `l` headers later than 5 s, `p` little for each request
/// (under 4 KiB/s), `c` 503 above a number of requests at once, `b` 500, `r` a
/// limit on requests a second, `x` failures by chance, `q` one request at a
/// time, `g` a link with gaps, `d` a dead host, `i` groups interleaved.
///
/// What it leaves out: loss that slows a connection, connections that open
/// slowly, a rate that depends on how long a connection has been used,
/// refusals that last for a while and then stop, and any order among hosts
/// but the order of the reads.
fn drawn(seed: u64) -> Workload {
    let mut count = 0;
    let mut draw = || {
        count += 1;
        noise(seed ^ 0x5a5a_0000, count)
    };
    let between = |x: f64, low: f64, high: f64| low * (high / low).powf(x);
    let mut tags = String::new();
    let mut hosts = Vec::new();
    for _ in 0..if draw() < 0.25 { 2 } else { 1 } {
        let mut host = Host::at(between(draw(), 0.02, 5.0));
        if draw() < 0.12 {
            host.headers = between(draw(), 5.0, 25.0);
            tags.push('l');
        }
        if draw() < 0.55 {
            host.capacity = between(draw(), 3.0 * KIB, 20e6);
        }
        host.vary = match (draw() * 8.0) as u64 {
            0 => Vary::Alternate(0.5 * draw()),
            1 | 2 => Vary::Random(draw(), seed),
            3 => Vary::Falls(20.0 * draw(), between(draw(), 4.0 * KIB, 1e6)),
            4 => {
                let every = between(draw(), 4.0, 60.0);
                tags.push('g');
                Vary::Blips(every, every * 0.4 * draw())
            }
            _ => Vary::Steady,
        };
        if !host.capacity.is_finite() && !matches!(host.vary, Vary::Steady) {
            host.capacity = 40e6;
        }
        let least = match host.vary {
            Vary::Falls(_, to) => to.min(host.capacity),
            _ => host.capacity,
        };
        if least < 64.0 * KIB {
            tags.push('s');
        }
        if draw() < 0.2 {
            host.per_request = between(draw(), 1.2 * KIB, 5e6);
            if host.per_request < 4.0 * KIB {
                tags.push('p');
            }
        }
        if draw() < 0.1 {
            host.each = between(draw(), 0.01, 2.0);
            tags.push('q');
        }
        if draw() < 0.2 {
            host.at_most = between(draw(), 2.0, 60.0) as usize;
            if draw() < 0.25 {
                host.over = Ill::Broken;
                tags.push('b');
            } else {
                tags.push('c');
            }
        }
        if draw() < 0.1 {
            host.per_second = between(draw(), 3.0, 300.0) as usize;
            tags.push('r');
        }
        if draw() < 0.25 {
            host.at_random = between(draw(), 1e-4, 1e-2);
            if draw() < 0.4 {
                host.ill = Ill::Lost;
            }
            tags.push('x');
        }
        if draw() < 0.1 {
            host.wave = (9.0 * draw()) as usize;
        }
        if draw() < 0.2 {
            host.unfair = 1.0 + 4.0 * draw();
        }
        hosts.push(host);
    }
    let mut groups: Vec<Vec<Read>> = Vec::new();
    for group in 0..1 + (3.0 * draw()) as usize {
        let host = (draw() * hosts.len() as f64) as usize;
        let size = between(draw(), 300.0, 4e6);
        let from = &hosts[host];
        let least = match from.vary {
            Vary::Falls(_, to) => to,
            _ => from.capacity * 0.6,
        };
        // What a limit of 8 gets of the host in 50 minutes.
        let rate = least.min(8.0 * from.per_request) / size;
        let rate = rate.min(8.0 / from.headers).min(1.0 / from.each.max(1e-9));
        let rate = rate.min(from.per_second as f64);
        let most = (3000.0 * rate).clamp(1.0, 6000.0);
        let count = between(draw(), 1.0, most) as usize;
        let at = if group == 0 { 0.0 } else { 20.0 * draw() };
        let mut some = spread(count.max(1), size as u64, at);
        for read in &mut some {
            read.host = host;
            read.quirk = match draw() {
                x if x < 0.001 => Quirk::Stalls,
                x if x < 0.002 => Quirk::Slow(3e3),
                _ => Quirk::None,
            };
        }
        groups.push(some);
    }
    // Interleaved, the groups are handed over together, each spread evenly
    // among the others, as a query asks for indexes and points at once.
    let interleaved = groups.len() > 1 && draw() < 0.5;
    let mut reads: Vec<Read> = if interleaved {
        tags.push('i');
        let mut placed: Vec<(f64, Read)> = Vec::new();
        for group in &groups {
            let count = group.len() as f64;
            for (i, read) in group.iter().enumerate() {
                placed.push(((i as f64 + 0.5) / count, Read { at: 0.0, ..*read }));
            }
        }
        placed.sort_by(|a, b| a.0.total_cmp(&b.0));
        placed.into_iter().map(|(_, read)| read).collect()
    } else {
        groups.concat()
    };
    if draw() < 0.05 {
        hosts.push(Host::at(0.1));
        let mut dead = odd(
            1 + (8.0 * draw()) as usize,
            hosts.len() - 1,
            375,
            Quirk::Dead,
        );
        dead.extend(reads);
        reads = dead;
        tags.push('d');
    }
    let mut tags: Vec<char> = tags.chars().collect();
    tags.sort_unstable();
    tags.dedup();
    let tags: String = tags.into_iter().collect();
    Workload {
        name: format!("drawn {seed} [{tags}]"),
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

/// Refusals by chance, 3 in 1000: H, which takes the limit of each for one
/// of the server's, sticks low; without its memory it does not; and a rule
/// that lets a failure among many answers pass is hardly slowed.
#[test]
fn refusals_by_chance() {
    let work = named("[9] 3 in 1000 answered 503, 8000 of 375 B");
    let seconds = |rule: &str| {
        let out = simulate(&work, rule, 3000.0);
        assert_eq!((out.done, out.failed), (8000, 0), "{rule}");
        out.seconds
    };
    let (h, without, tolerant) = (seconds("H"), seconds("H-4"), seconds("H-4w+"));
    assert!(h > 900.0, "{h}");
    assert!((150.0..250.0).contains(&without), "{without}");
    assert!(tolerant < 60.0, "{tolerant}");
    assert!(seconds("G'w+") < 60.0);
}

/// Small reads among tiles on a slow link, and a server that answers 500
/// above 20 requests: what H was tuned on. The first is mended here only: on
/// the real scheduler the tuned rule still had 16 bodies cut.
#[test]
fn what_the_tuned_h_mends() {
    let mixed = named("[9] 16 KiB/s, 40 tiles among 400 of 375 B");
    assert!(simulate(&mixed, "H-4", 3000.0).cut > 10);
    assert_eq!(simulate(&mixed, "H-4w", 3000.0).cut, 0);
    let broken = named("[9] 500 above 20, 1500 tiles");
    assert!(simulate(&broken, "H-4", 3000.0).failed > 1000);
    assert_eq!(simulate(&broken, "H-4w", 3000.0).failed, 0);
}

/// When most requests are answered 500, every rule that halves only on 503,
/// timeouts and lost connections stays where they fail; one that halves on
/// any failure that is not one among many does not.
#[test]
fn a_server_that_breaks_under_few_requests() {
    let mut work = named("[9] 500 above 20, 1500 tiles");
    work.hosts[0].at_most = 4;
    for rule in ["A", "H-4w+", "G'w+"] {
        assert!(simulate(&work, rule, 3000.0).failed > 500, "{rule}");
    }
    for rule in ["H-4w*", "G'w*"] {
        assert_eq!(simulate(&work, rule, 3000.0).failed, 0, "{rule}");
    }
}

/// Only an answer in full proves that a raise did no harm: an error page
/// does not, whatever its status.
#[test]
fn an_error_proves_nothing() {
    let http = HttpSettings::default();
    let start = Instant::now();
    let at = |millis| start + Duration::from_millis(millis);
    for (ok, limit) in [(true, 12), (false, 8)] {
        let mut rule = rule("H-4", &http, start);
        let ended = Attempt {
            id: 1,
            started: at(0),
            body: ok.then(|| at(300)),
            bytes: 100,
            ok,
            failed: (!ok).then_some(Failure::TransientStatus),
        };
        rule.waited();
        rule.attempts(at(400), &[], &[ended]);
        rule.tick(at(1000));
        assert_eq!(rule.get(), limit, "{ok}");
    }
}

/// The body that a rule is shown starts with the headers of the object: not
/// with those of a redirect on the way to it, after which the request waits
/// for another server.
#[test]
fn a_redirect_is_no_answer() {
    let http = HttpSettings::default();
    let server = TestServer::start();
    server.faults("/x", [Fault::Redirect(302, "/moved".into())]);
    server.faults("/moved", [Fault::Stall]);
    let client = Arc::new(HttpClient::new(&http, &Environment::default()).unwrap());
    let scheduler = Arc::new(Scheduler::new(client, &http));
    *scheduler.shared.tracks.lock().unwrap() = Some(Tracks::default());
    let url = Url::parse(&server.url("/x")).unwrap();
    let source = ScheduledObject::new(Arc::clone(&scheduler), url);
    let reader = thread::spawn(move || source.read(0..100));
    let deadline = Instant::now() + Duration::from_secs(60);
    while server.seen().len() < 2 {
        assert!(Instant::now() < deadline, "the redirect was not followed");
        thread::sleep(Duration::from_millis(1));
    }
    {
        let tracks = scheduler.shared.tracks.lock().unwrap();
        let in_flight = &tracks.as_ref().unwrap().in_flight;
        assert_eq!(in_flight.len(), 1);
        assert_eq!(in_flight[0].body.get(), None);
    }
    scheduler.cancel();
    assert!(reader.join().unwrap().is_err());
}

/// The tolerant variant passes a failure on when it is more than one in
/// twenty of what ended in the last three intervals.
#[test]
fn a_failure_among_many_answers_passes() {
    let http = HttpSettings::default();
    let start = Instant::now();
    let at = |millis| start + Duration::from_millis(millis);
    let answers = |count: u64| -> Vec<Attempt> {
        let answer = |id| Attempt {
            id,
            started: at(0),
            body: Some(at(100)),
            bytes: 100,
            ok: true,
            failed: None,
        };
        (0..count).map(answer).collect()
    };
    for (count, failures, limit) in [(18, 1, 4), (19, 1, 8), (100, 5, 8), (100, 6, 4)] {
        let mut rule = rule("H-4+", &http, start);
        rule.attempts(at(200), &[], &answers(count));
        for _ in 0..failures {
            rule.halve(at(300));
        }
        assert_eq!(rule.get(), limit, "{failures} among {count}");
        // The answers are forgotten after three seconds.
        rule.halve(at(3300));
        assert!(rule.get() < 8);
    }
}
