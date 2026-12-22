//! A link simulated in virtual time, which drives the rules of the
//! scheduler (`core`: the limit of IO-6, the retries of IO-9, the counters)
//! and the minimum rate of D33 (the client's `RateGuard`) as the threads and
//! the client would, to show what they do together on a link slower than
//! the limit of requests in flight times the minimum rate (the plan, P1-5
//! part 1's note to part 2).
//!
//! The link is a fluid model: its capacity is shared equally among the
//! bodies that flow, each taking at most a capacity of its own (what one
//! connection carries, set by its window and round trip); every request
//! waits a fixed delay for its headers before its body flows, and its
//! minimum rate is counted from there, over windows of 60 s, as the meter
//! counts it. Time moves in steps of 50 ms. It is a model, not a
//! measurement.
//!
//! What it shows with the defaults: on a slow link, steady or varying by
//! 10 % or 30 % from one second to the next, the cap of IO-6 keeps the limit
//! at what the link can serve above the minimum rate, few bodies are cut or
//! none, and every read completes, where the rule first specified fails
//! most of them. The comparison of that rule with four others on 15 cases,
//! on which the owner chose the rule built (D40, OQ-37), is printed by
//! `tables` and pinned by `the_rules_compared`. Five more cases show where
//! the cap holds the limit down although no body is in danger (OQ-38,
//! `where_the_cap_misjudges`).

use std::time::{Duration, Instant};

use super::candidates::{Fixed, Grow, Grown, Probe};
use super::core::{Core, Gate, Job, Outcome};
use super::limit::{Limit, Rule};
use crate::batch::ReadKind;
use crate::error::Failure;
use crate::http::RateGuard;
use crate::settings::{HttpSettings, SchedulerSettings};

const STEP_MS: u64 = 50;

/// A link: what it carries in all, what one request can take, and how long
/// a request waits for its headers.
#[derive(Clone, Copy, Debug)]
struct Link {
    /// Bytes per second, for the time in seconds since the start.
    capacity: fn(f64) -> f64,
    per_request: f64,
    headers: Duration,
}

/// What a simulated run gave.
#[derive(Debug, Default)]
struct Report {
    done: usize,
    failed: usize,
    retries: u64,
    /// Attempts cut by the minimum rate of D33.
    cut: u64,
    /// Throttling answers.
    throttled: u64,
    /// The most attempts of a read.
    most_attempts: u32,
    /// When the last read ended, in seconds.
    end: f64,
    /// The limit at the end of each second.
    limits: Vec<usize>,
    /// The requests in flight at the end of each second.
    in_flight: Vec<usize>,
}

/// An attempt in flight.
struct Attempt {
    job: Job<usize>,
    /// When its body starts to flow, in steps.
    body_from: u64,
    /// Bytes received, with their fraction.
    received: f64,
    /// The minimum rate of D33, from the start of the body.
    guard: Option<RateGuard>,
    /// Whether the server answers it 429 or 503, with its headers.
    throttled: bool,
}

/// Jitter from a fixed seed (SplitMix64), so that runs repeat.
struct Seeded(u64);

impl Seeded {
    fn draw(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        0.5 + (z >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A case: a link, the reads and when they are handed over, and a server
/// that throttles.
#[derive(Clone)]
struct Scenario {
    name: &'static str,
    link: Link,
    /// Each read: when it is handed over, in seconds, and its size.
    reads: Vec<(f64, u64)>,
    /// Whether the server throttles an attempt: by the number of attempts
    /// made before it and the requests in flight with it.
    throttle: fn(u64, usize) -> bool,
    /// When the run is given up, in seconds.
    horizon: u64,
}

fn never(_: u64, _: usize) -> bool {
    false
}

/// The rules compared (OQ-37, OQ-38).
#[derive(Clone, Copy, Debug)]
enum Which {
    /// IO-6 as first specified.
    A,
    /// A cap, and growth by probing.
    B,
    /// A cap, and growth while requests wait.
    C,
    /// C with at most one halving per interval.
    D,
    /// B with at most one halving per interval: the rule of the product.
    E,
    /// E as it was simulated when the owner chose it.
    Simulated,
    /// E with a cap only from intervals through which a body flowed.
    F,
    /// A fixed limit, the reference.
    Fixed(usize),
}

impl Which {
    fn rule(
        self,
        settings: &SchedulerSettings,
        http: &HttpSettings,
        now: Instant,
    ) -> Box<dyn Rule> {
        match self {
            Self::A => Box::new(Grown::new(settings, now)),
            Self::B => Box::new(Probe::new(settings, http.min_body_rate, now)),
            Self::C => Box::new(Grow::new(settings, http.min_body_rate, now)),
            Self::D => Box::new(Grow::once(settings, http.min_body_rate, now)),
            Self::E => Box::new(Limit::new(settings, http.min_body_rate, now)),
            Self::Simulated => Box::new(Probe::once(settings, http.min_body_rate, now)),
            Self::F => Box::new(Probe::flowing(settings, http.min_body_rate, now)),
            Self::Fixed(limit) => Box::new(Fixed(limit)),
        }
    }
}

/// Reads `sizes` bytes, one request each, all handed over at once, over
/// `link`, with the rule of IO-6, until every read has ended or `horizon`
/// seconds have passed.
fn run(
    settings: &SchedulerSettings,
    http: &HttpSettings,
    link: Link,
    sizes: &[u64],
    horizon: u64,
) -> Report {
    let scenario = Scenario {
        name: "",
        link,
        reads: sizes.iter().map(|size| (0.0, *size)).collect(),
        throttle: never,
        horizon,
    };
    simulate(&scenario, Which::E, settings, http)
}

/// Runs `scenario` with the rule `which`.
fn simulate(
    scenario: &Scenario,
    which: Which,
    settings: &SchedulerSettings,
    http: &HttpSettings,
) -> Report {
    let link = scenario.link;
    let sizes: Vec<u64> = scenario.reads.iter().map(|(_, size)| *size).collect();
    let start = Instant::now();
    let at = |step: u64| start + Duration::from_millis(step * STEP_MS);
    let host: std::sync::Arc<str> = std::sync::Arc::from("link:443");
    let mut core: Core<usize> = Core::with_rule(settings, which.rule(settings, http, start));
    let mut queued: Vec<(u64, usize)> = scenario
        .reads
        .iter()
        .enumerate()
        .map(|(read, (when, _))| (((when * 1000.0) as u64).div_ceil(STEP_MS), read))
        .collect();
    queued.sort();
    queued.reverse();
    let headers = (link.headers.as_millis() as u64).div_ceil(STEP_MS);
    let mut jitter = Seeded(0x5eed);
    let mut in_flight: Vec<Attempt> = Vec::new();
    let mut report = Report::default();
    let mut attempts_made = 0u64;
    let dt = STEP_MS as f64 / 1000.0;
    let mut step = 0;
    while report.done + report.failed < sizes.len() && step * STEP_MS < scenario.horizon * 1000 {
        let now = at(step);
        while queued.last().is_some_and(|(when, _)| *when <= step) {
            let (_, read) = queued.pop().unwrap_or_default();
            core.submit(now, std::sync::Arc::clone(&host), ReadKind::Points, read);
        }
        while let Some(job) = core.start(now, |_| Gate::Start) {
            core.sent(&host, ReadKind::Points);
            report.most_attempts = report.most_attempts.max(job.attempts());
            let throttled = (scenario.throttle)(attempts_made, in_flight.len() + 1);
            attempts_made += 1;
            in_flight.push(Attempt {
                job,
                body_from: step + headers,
                received: 0.0,
                guard: None,
                throttled,
            });
        }
        // Of the rules compared here only F looks at them, and at the start
        // of the bodies alone.
        let bodies: Vec<_> = in_flight
            .iter()
            .filter(|attempt| attempt.body_from <= step)
            .map(|attempt| super::limit::Attempt {
                id: 0,
                started: at(attempt.body_from),
                body: Some(at(attempt.body_from)),
                bytes: 0,
                ok: false,
                failed: None,
            })
            .collect();
        core.attempts(now, &bodies, &[]);
        let then = at(step + 1);
        let flowing = in_flight
            .iter()
            .filter(|a| step >= a.body_from && !a.throttled)
            .count();
        let share = if flowing == 0 {
            0.0
        } else {
            ((link.capacity)(step as f64 * dt) / flowing as f64).min(link.per_request) * dt
        };
        let mut ended = Vec::new();
        for (i, attempt) in in_flight.iter_mut().enumerate() {
            if step < attempt.body_from {
                continue;
            }
            if attempt.throttled {
                ended.push((i, Err(Failure::Throttled)));
                continue;
            }
            let guard = attempt.guard.get_or_insert_with(|| {
                RateGuard::new(http.min_body_rate, http.body_rate_window, now)
            });
            let size = sizes[attempt.job.data] as f64;
            let before = attempt.received.floor();
            attempt.received = (attempt.received + share).min(size);
            let bytes = (attempt.received.floor() - before) as u64;
            core.received(then, &host, ReadKind::Points, bytes);
            if attempt.received >= size {
                ended.push((i, Ok(())));
            } else if !guard.record(bytes, then) {
                ended.push((i, Err(Failure::Timeout)));
            }
        }
        for (i, result) in ended.into_iter().rev() {
            let attempt = in_flight.swap_remove(i);
            match result {
                Err(Failure::Timeout) => report.cut += 1,
                Err(Failure::Throttled) => report.throttled += 1,
                _ => {}
            }
            match core.finished(then, attempt.job, result, || jitter.draw()) {
                Outcome::Done(_) => report.done += 1,
                Outcome::Failed { .. } => report.failed += 1,
                Outcome::Retry(_) => {}
            }
            report.end = (step + 1) as f64 * dt;
        }
        step += 1;
        if step % (1000 / STEP_MS) == 0 {
            report.limits.push(core.limit());
            report.in_flight.push(in_flight.len());
        }
    }
    report.retries = core
        .hosts_at(at(step))
        .get(&host)
        .map_or(0, |kinds| kinds.points.retries);
    report
}

const KIB: f64 = 1024.0;

/// The defaults of the specification: IO-6, IO-9 and D33.
fn defaults() -> (SchedulerSettings, HttpSettings) {
    (SchedulerSettings::default(), HttpSettings::default())
}

/// A link of `capacity` bytes per second, a request taking at most 800 KB/s
/// and waiting 0.3 s for its headers, as on the host of P0-6.
fn steady(capacity: fn(f64) -> f64) -> Link {
    Link {
        capacity,
        per_request: 800e3,
        headers: Duration::from_millis(300),
    }
}

/// The most the limit was after `from` seconds.
fn most_after(report: &Report, from: usize) -> usize {
    report.limits.iter().skip(from).copied().max().unwrap_or(0)
}

/// A link of 4 KiB/s from the start, less than the 8 requests a run
/// starts with times 1 KiB/s. The first interval caps the limit at 1, and it
/// is then 1 or, on trial, 2, which the link serves at 2 KiB/s each. The 8
/// bodies that the run started with get 0.5 KiB/s each and are cut at the
/// end of their first window; nothing is cut after them.
#[test]
fn a_link_slower_than_the_limit_at_the_start() {
    let (settings, http) = defaults();
    let sizes = vec![200 << 10; 60];
    let report = run(&settings, &http, steady(|_| 4.0 * KIB), &sizes, 6 * 3600);
    assert_eq!((report.done, report.failed), (60, 0));
    assert_eq!(
        (report.cut, report.retries, report.most_attempts),
        (8, 8, 2)
    );
    assert_eq!(most_after(&report, 0), 2);
}

/// Between one and two times the minimum rate, 1.5 KiB/s: one body alone
/// keeps the rate, two do not. After the 8 bodies of the start are cut, the
/// cap keeps the limit at 1, and no other body is.
#[test]
fn a_link_between_one_and_two_minimum_rates() {
    let (settings, http) = defaults();
    let sizes = vec![200 << 10; 20];
    let report = run(&settings, &http, steady(|_| 1.5 * KIB), &sizes, 12 * 3600);
    assert_eq!((report.done, report.failed), (20, 0));
    assert_eq!((report.retries, report.most_attempts), (8, 2));
    assert_eq!(most_after(&report, 0), 1);
}

/// A link slower than the minimum rate itself, 0.75 KiB/s: a body of more
/// than 45 KiB can never receive 60 KiB in a minute, alone or not, so each
/// of its six attempts is cut and the read fails, as D33 asks.
#[test]
fn a_link_slower_than_the_minimum_rate() {
    let (settings, http) = defaults();
    let sizes = vec![100 << 10; 3];
    let report = run(&settings, &http, steady(|_| 0.75 * KIB), &sizes, 6 * 3600);
    assert_eq!((report.done, report.failed), (0, 3));
    assert_eq!(report.most_attempts, 6);
}

/// The case of the plan's note: the limit has grown to the ceiling on a
/// fast link, which at 20 s slows to 32 KiB/s, half of 64 times 1 KiB/s.
/// The first whole second of it caps the limit at 16. The bodies in flight
/// then are not stopped: those not done at the end of their window, 80 s in,
/// are cut, all at once, which halves the limit once. The run completes, 34
/// reads having used one retry, and the limit stays between 8 and 16.
#[test]
fn a_link_that_slows_after_the_limit_grew() {
    let (settings, http) = defaults();
    let link = steady(|t| if t < 20.0 { 40e6 } else { 32.0 * KIB });
    let sizes = vec![250_000; 3000];
    let report = run(&settings, &http, link, &sizes, 12 * 3600);
    assert_eq!(report.limits[..6], [12, 18, 27, 41, 62, 64]);
    assert_eq!((report.limits[19], report.limits[21]), (64, 16));
    assert_eq!((report.limits[79], report.limits[80]), (16, 8));
    assert_eq!((report.done, report.failed), (3000, 0));
    assert_eq!((report.retries, report.most_attempts), (34, 2));
    assert_eq!(most_after(&report, 21), 16);
}

/// A link of 4 KiB/s whose rate is 10 % below and above it in turn, a second
/// each, as a full link varies, on which the rule first specified failed
/// every read (OQ-37): as on the steady link, only the bodies of the start
/// are cut.
#[test]
fn a_varying_link_slower_than_the_ceiling_times_the_minimum_rate() {
    let (settings, http) = defaults();
    let link = steady(|t| {
        4.0 * KIB
            * if (t as u64).is_multiple_of(2) {
                0.9
            } else {
                1.1
            }
    });
    let sizes = vec![200 << 10; 40];
    let report = run(&settings, &http, link, &sizes, 6 * 3600);
    assert_eq!((report.done, report.failed), (40, 0));
    assert_eq!((report.cut, report.most_attempts), (8, 2));
    assert_eq!(most_after(&report, 0), 2);
}

/// The same variation on a link of 64 KiB/s: the cap, about 32, leaves each
/// body 2 KiB/s, and nothing is cut.
#[test]
fn a_varying_link_as_fast_as_the_ceiling_times_the_minimum_rate() {
    let (settings, http) = defaults();
    let link = steady(|t| {
        64.0 * KIB
            * if (t as u64).is_multiple_of(2) {
                0.9
            } else {
                1.1
            }
    });
    let sizes = vec![200 << 10; 40];
    let report = run(&settings, &http, link, &sizes, 6 * 3600);
    assert_eq!(most_after(&report, 0), 34);
    assert_eq!((report.done, report.failed, report.cut), (40, 0, 0));
}

/// The same at 16 KiB/s, from bodies of 100 KiB to 2 MiB: none is cut.
#[test]
fn a_varying_link_of_16_kib_per_second() {
    let (settings, http) = defaults();
    let link = steady(|t| {
        16.0 * KIB
            * if (t as u64).is_multiple_of(2) {
                0.9
            } else {
                1.1
            }
    });
    for size in [100 << 10, 200 << 10, 400 << 10, 2 << 20] {
        let report = run(&settings, &http, link, &vec![size; 40], 6 * 3600);
        assert_eq!((report.done, report.failed, report.cut), (40, 0, 0));
        assert_eq!(most_after(&report, 0), 8);
    }
}

/// The cases on which the rules were compared when the owner chose (OQ-37),
/// with the defaults.
fn scenarios() -> Vec<Scenario> {
    // A link of the host of P0-6: 0.28 s to the headers, 800 KB/s for one
    // request, the rate growing with the requests.
    let fast = Link {
        capacity: |_| 1e12,
        per_request: 800e3,
        headers: Duration::from_millis(280),
    };
    // A server that answers in 20 ms, small bodies.
    let quick = Link {
        capacity: |_| 1e12,
        per_request: 800e3,
        headers: Duration::from_millis(20),
    };
    let slow = |capacity: fn(f64) -> f64| Link {
        capacity,
        per_request: 800e3,
        headers: Duration::from_millis(300),
    };
    // Sizes 20 % below and above `size`, spread evenly in a fixed order, so
    // that requests do not move in step.
    let vary = |i: usize, size: u64| {
        let spread = ((i as f64 * 0.618_034) % 1.0) * 0.4 + 0.8;
        (size as f64 * spread) as u64
    };
    let all =
        |count: usize, size: u64| (0..count).map(|i| (0.0, vary(i, size))).collect::<Vec<_>>();
    let tiles = all(40, 200 << 10);
    let hours = 12 * 3600;
    let case = |name, link, reads, throttle, horizon| Scenario {
        name,
        link,
        reads,
        throttle,
        horizon,
    };
    vec![
        case(
            "fast, rate grows with requests",
            fast,
            all(3000, 250_000),
            never,
            hours,
        ),
        case(
            "10 MB/s in all",
            Link {
                capacity: |_| 10e6,
                ..fast
            },
            all(3000, 250_000),
            never,
            hours,
        ),
        case(
            "one throttling wave, then steady",
            quick,
            all(1200, 10_000),
            |attempt, _| attempt < 8,
            hours,
        ),
        case(
            "throttles above 20 in flight",
            quick,
            all(3000, 10_000),
            |_, in_flight| in_flight > 20,
            hours,
        ),
        case(
            "bursts of 40 every 2 s",
            quick,
            (0..400)
                .map(|i| (2.0 * (i / 40) as f64, vary(i, 10_000)))
                .collect(),
            never,
            hours,
        ),
        case(
            "steady 4 KiB/s",
            slow(|_| 4.0 * KIB),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "steady 16 KiB/s",
            slow(|_| 16.0 * KIB),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "steady 64 KiB/s",
            slow(|_| 64.0 * KIB),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "4 KiB/s ±10 %",
            slow(|t| {
                4.0 * KIB
                    * if (t as u64).is_multiple_of(2) {
                        0.9
                    } else {
                        1.1
                    }
            }),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "16 KiB/s ±10 %",
            slow(|t| {
                16.0 * KIB
                    * if (t as u64).is_multiple_of(2) {
                        0.9
                    } else {
                        1.1
                    }
            }),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "64 KiB/s ±10 %",
            slow(|t| {
                64.0 * KIB
                    * if (t as u64).is_multiple_of(2) {
                        0.9
                    } else {
                        1.1
                    }
            }),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "4 KiB/s ±30 %",
            slow(|t| {
                4.0 * KIB
                    * if (t as u64).is_multiple_of(2) {
                        0.7
                    } else {
                        1.3
                    }
            }),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "16 KiB/s ±30 %",
            slow(|t| {
                16.0 * KIB
                    * if (t as u64).is_multiple_of(2) {
                        0.7
                    } else {
                        1.3
                    }
            }),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "64 KiB/s ±30 %",
            slow(|t| {
                64.0 * KIB
                    * if (t as u64).is_multiple_of(2) {
                        0.7
                    } else {
                        1.3
                    }
            }),
            tiles.clone(),
            never,
            hours,
        ),
        case(
            "40 MB/s, then 32 KiB/s from 10 s",
            Link {
                capacity: |t| if t < 10.0 { 40e6 } else { 32.0 * KIB },
                ..fast
            },
            all(2000, 250_000),
            never,
            hours,
        ),
    ]
}

/// Cases that the comparison of OQ-37 did not have, each found while the rule
/// chosen from it was built (OQ-38): on none of them is the minimum rate in
/// danger, since the link carries what is asked of it and every body ends
/// within a second. Its cases handed reads over at the start of an interval,
/// asked for 10 KB or more, and had their headers within 0.3 s.
fn cases_beyond() -> Vec<Scenario> {
    let link = |headers| Link {
        capacity: |_| 1e12,
        per_request: 800e3,
        headers: Duration::from_millis(headers),
    };
    let case = |name, headers, reads: Vec<(f64, u64)>| Scenario {
        name,
        link: link(headers),
        reads,
        throttle: never,
        horizon: 12 * 3600,
    };
    let all = |count: usize, size: u64| vec![(0.0, size); count];
    vec![
        case("headers of 375 bytes, 0.1 s away", 100, all(2000, 375)),
        case("headers of 375 bytes, 0.28 s away", 280, all(2000, 375)),
        case("tiles, 0.7 s to the first byte", 700, all(1000, 250_000)),
        case("tiles, 1.5 s to the first byte", 1500, all(1000, 250_000)),
        case(
            "tiles handed over 0.1 s before the end of an interval",
            280,
            vec![(0.9, 250_000); 1000],
        ),
    ]
}

/// The fixed limits a case is also run with, the best of which, among
/// those that complete every read, is the reference.
const FIXED: [usize; 9] = [1, 2, 4, 8, 16, 24, 32, 48, 64];

/// The best fixed limit of a case and its time, among those that complete
/// every read.
fn best(
    scenario: &Scenario,
    settings: &SchedulerSettings,
    http: &HttpSettings,
) -> Option<(usize, f64)> {
    FIXED
        .iter()
        .filter_map(|&limit| {
            let report = simulate(scenario, Which::Fixed(limit), settings, http);
            (report.failed == 0 && report.done == scenario.reads.len())
                .then_some((limit, report.end))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// A time no rule can beat: every byte carried at the most the link and
/// the ceiling of requests allow; every request's headers and body, one
/// alone, spread over the ceiling of requests; the last read handed over
/// waiting at least its own.
fn bound(scenario: &Scenario, ceiling: usize) -> f64 {
    let link = scenario.link;
    let total: u64 = scenario.reads.iter().map(|(_, size)| *size).sum();
    let dt = STEP_MS as f64 / 1000.0;
    let (mut carried, mut time) = (0.0, 0.0);
    while carried < total as f64 {
        carried += (link.capacity)(time).min(ceiling as f64 * link.per_request) * dt;
        time += dt;
    }
    let one = |size: u64| link.headers.as_secs_f64() + size as f64 / link.per_request;
    let last = scenario
        .reads
        .iter()
        .map(|(when, size)| when + one(*size))
        .fold(0.0, f64::max);
    let busy: f64 = scenario
        .reads
        .iter()
        .map(|(_, size)| one(*size))
        .sum::<f64>()
        / ceiling as f64;
    time.max(last).max(busy)
}

/// Prints the tables of OQ-37 and OQ-38, the 15 cases of the first and then
/// the five of the second: `cargo test --release -p lasr-io --lib
/// scheduler::sim::tables -- --ignored --nocapture`.
#[test]
#[ignore = "prints the tables of OQ-37 and OQ-38; slow in a debug build"]
fn tables() {
    let (settings, http) = defaults();
    println!(
        "| Case | Rule | Read | Failed | Time (s) | Bound (s) | Best fixed (limit: s) | Time / best fixed | Limit at 1, 2, 5, 10, 30 s, peak, end | Retries | Throttled | Cut |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for scenario in scenarios().into_iter().chain(cases_beyond()) {
        let best = best(&scenario, &settings, &http);
        let bound = bound(&scenario, settings.ceiling);
        for which in [Which::A, Which::B, Which::C, Which::D, Which::E, Which::F] {
            let report = simulate(&scenario, which, &settings, &http);
            let peak = report.limits.iter().copied().max().unwrap_or(0);
            let limit = |second: usize| {
                report
                    .limits
                    .get(second - 1)
                    .map_or("-".to_string(), ToString::to_string)
            };
            let best_text = best.map_or("none".to_string(), |(limit, time)| {
                format!("{limit}: {time:.1}")
            });
            let ratio = match best {
                Some((_, time)) if report.failed == 0 => format!("{:.2}", report.end / time),
                _ => "-".to_string(),
            };
            println!(
                "| {} | {:?} | {}/{} | {} | {:.1} | {:.1} | {} | {} | {}, {}, {}, {}, {}, {}, {} | {} | {} | {} |",
                scenario.name,
                which,
                report.done,
                scenario.reads.len(),
                report.failed,
                report.end,
                bound,
                best_text,
                ratio,
                limit(1),
                limit(2),
                limit(5),
                limit(10),
                limit(30),
                peak,
                report.limits.last().copied().unwrap_or(0),
                report.retries,
                report.throttled,
                report.cut,
            );
        }
    }
}

/// The comparison of OQ-37, pinned: in each case, what each rule gives, as
/// reads completed, reads failed, retries, and the limit at the end. The
/// table of the report prints the rest (`tables`).
#[test]
fn the_rules_compared() {
    let (settings, http) = defaults();
    let cases = scenarios();
    let case = |name: &str| {
        cases
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| panic!("no case {name}"))
    };
    let outcome = |name: &str, which: Which| {
        let report = simulate(case(name), which, &settings, &http);
        (
            report.done,
            report.failed,
            report.retries,
            report.limits.last().copied().unwrap_or(0),
        )
    };
    // After one throttling wave on a steady server, A stays
    // at 1 to the end; D and E halve once and grow back.
    assert_eq!(
        outcome("one throttling wave, then steady", Which::A),
        (1200, 0, 8, 1)
    );
    assert_eq!(
        outcome("one throttling wave, then steady", Which::D),
        (1200, 0, 8, 48)
    );
    assert_eq!(
        outcome("one throttling wave, then steady", Which::E),
        (1200, 0, 8, 48)
    );
    // Bursts with idle gaps ratchet A to the ceiling; E grows
    // only while a probe pays.
    assert_eq!(outcome("bursts of 40 every 2 s", Which::A).3, 64);
    assert_eq!(outcome("bursts of 40 every 2 s", Which::E).3, 8);
    // Slow links that vary: A fails reads, the others complete them.
    for name in [
        "4 KiB/s ±10 %",
        "16 KiB/s ±10 %",
        "4 KiB/s ±30 %",
        "16 KiB/s ±30 %",
    ] {
        assert!(outcome(name, Which::A).1 > 0, "{name}");
        for which in [Which::B, Which::C, Which::D, Which::E] {
            assert_eq!(outcome(name, which).1, 0, "{name} {which:?}");
        }
    }
    // A server that throttles above 20 in flight: one halving per interval
    // throttles less and ends sooner.
    let throttles = |which| {
        simulate(
            case("throttles above 20 in flight"),
            which,
            &settings,
            &http,
        )
    };
    let (c, d) = (throttles(Which::C), throttles(Which::D));
    assert_eq!((c.throttled, d.throttled), (35, 20));
    assert!(d.end < c.end / 2.0, "{} {}", d.end, c.end);
}

/// The rule of the product takes every case, second by second, through the
/// limits that candidate E took it through when the owner chose it: what was
/// compared is what was built.
#[test]
fn the_rule_built_is_the_one_compared() {
    let (settings, http) = defaults();
    for case in scenarios().iter().chain(&cases_beyond()) {
        let built = simulate(case, Which::E, &settings, &http);
        let compared = simulate(case, Which::Simulated, &settings, &http);
        assert_eq!(built.limits, compared.limits, "{}", case.name);
        assert_eq!(built.end, compared.end, "{}", case.name);
    }
}

/// Where the cap of IO-6 holds the limit down although no body is in danger
/// (OQ-38): it takes the bytes of an interval for what the link can carry.
/// Many small reads, or an interval spent waiting for headers, bring few
/// bytes on any link; the limit falls to 1, one request at a time then
/// brings too few to raise the cap, and the run ends 50 times later than at
/// the best fixed limit. Every read still completes. Candidate F, which caps
/// only on an interval through which a body flowed, stays within 1.7 times
/// the best fixed limit here, and on the slow links completes every read as
/// E does.
#[test]
fn where_the_cap_misjudges() {
    let (settings, http) = defaults();
    let mut times = Vec::new();
    for case in &cases_beyond() {
        let (_, best) = best(case, &settings, &http).unwrap();
        let [e, f] = [Which::E, Which::F].map(|which| {
            let report = simulate(case, which, &settings, &http);
            assert_eq!((report.failed, report.cut), (0, 0), "{}", case.name);
            assert_eq!(report.done, case.reads.len(), "{}", case.name);
            report.end / best
        });
        assert!(f < 1.75, "{}: {f}", case.name);
        times.push(e);
    }
    // Small reads 0.28 s away, and headers slower than an interval.
    assert!(times[1] > 50.0 && times[3] > 50.0, "{times:?}");
    // Small reads 0.1 s away, and reads handed over late in an interval.
    assert!(times[0] > 2.0 && times[4] > 2.0, "{times:?}");
    for case in &scenarios() {
        assert_eq!(
            simulate(case, Which::F, &settings, &http).failed,
            0,
            "{}",
            case.name
        );
    }
}
