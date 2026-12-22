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
//! What it shows with the defaults: on a steady link slower than the limit
//! times 1 KiB/s, the bodies in flight are cut once, the limit halves to 1
//! and the run completes, every read cut at most three times; but when the
//! rate of a full link varies by 10 % from one second to the next, the
//! limit grows back to the ceiling within half a minute of each halving,
//! and on a link slower than the ceiling times 1 KiB/s (64 KiB/s) every read
//! runs out of retries (OQ-37).

use std::time::{Duration, Instant};

use super::core::{Core, Gate, Job, Outcome};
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
    /// The most attempts of a read.
    most_attempts: u32,
    /// When the last read ended, in seconds.
    end: f64,
    /// The limit at the end of each second.
    limits: Vec<usize>,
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

/// Reads `sizes` bytes, one request each, over `link`, with the settings
/// of the scheduler and of D33 given, until every read has ended or
/// `horizon` seconds have passed.
fn run(
    settings: &SchedulerSettings,
    http: &HttpSettings,
    link: Link,
    sizes: &[u64],
    horizon: u64,
) -> Report {
    let start = Instant::now();
    let at = |step: u64| start + Duration::from_millis(step * STEP_MS);
    let host: std::sync::Arc<str> = std::sync::Arc::from("link:443");
    let mut core: Core<usize> = Core::new(settings, start);
    for read in 0..sizes.len() {
        core.submit(start, std::sync::Arc::clone(&host), ReadKind::Points, read);
    }
    let headers = (link.headers.as_millis() as u64).div_ceil(STEP_MS);
    let mut jitter = Seeded(0x5eed);
    let mut in_flight: Vec<Attempt> = Vec::new();
    let mut report = Report::default();
    let dt = STEP_MS as f64 / 1000.0;
    let mut step = 0;
    while report.done + report.failed < sizes.len() && step * STEP_MS < horizon * 1000 {
        let now = at(step);
        while let Some(job) = core.start(now, |_| Gate::Start) {
            core.sent(&host, ReadKind::Points);
            report.most_attempts = report.most_attempts.max(job.attempts());
            in_flight.push(Attempt {
                job,
                body_from: step + headers,
                received: 0.0,
                guard: None,
            });
        }
        let then = at(step + 1);
        let flowing = in_flight.iter().filter(|a| step >= a.body_from).count();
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
            if result.is_err() {
                report.cut += 1;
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
        }
    }
    report.retries = core.hosts_at(at(step))[&host].points.retries;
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
/// starts with times 1 KiB/s. The limit grows to 12 and then 18 in the first
/// two seconds whatever the link: the first interval holds the wait for the
/// first headers, the second does not. The 18 bodies get 0.22 KiB/s each
/// and are all cut at the end of their first window, 60 s in; the halvings
/// take the limit to 1, a body alone gets 4 KiB/s, and the gap of a
/// request's headers between two bodies grows the limit to 2 at most. Every
/// read completes, the first 18 with one retry each.
#[test]
fn a_link_slower_than_the_limit_at_the_start() {
    let (settings, http) = defaults();
    let sizes = vec![200 << 10; 60];
    let report = run(&settings, &http, steady(|_| 4.0 * KIB), &sizes, 6 * 3600);
    assert_eq!(report.limits[..2], [12, 18]);
    assert_eq!((report.done, report.failed), (60, 0));
    assert_eq!(
        (report.cut, report.retries, report.most_attempts),
        (18, 18, 2)
    );
    assert_eq!(most_after(&report, 70), 2);
}

/// Between one and two times the minimum rate, 1.5 KiB/s: one body alone
/// keeps the rate, two do not. After the first wave, each time a body
/// completes the gap of the next request's headers grows the limit to 2,
/// and a minute later the two bodies in flight are cut. Every read
/// completes, after 2.7 retries on average and four attempts at most.
#[test]
fn a_link_between_one_and_two_minimum_rates() {
    let (settings, http) = defaults();
    let sizes = vec![200 << 10; 20];
    let report = run(&settings, &http, steady(|_| 1.5 * KIB), &sizes, 12 * 3600);
    assert_eq!((report.done, report.failed), (20, 0));
    assert_eq!((report.retries, report.most_attempts), (54, 4));
    assert_eq!(most_after(&report, 70), 2);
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
/// The bodies in flight are cut at the end of their window, 80 s in; the
/// limit halves to 1 within six cuts, long before a read runs out of
/// retries, and stays there: on a steady link the bytes no longer grow. The
/// run completes, 34 reads having used one retry.
#[test]
fn a_link_that_slows_after_the_limit_grew() {
    let (settings, http) = defaults();
    let link = steady(|t| if t < 20.0 { 40e6 } else { 32.0 * KIB });
    let sizes = vec![250_000; 3000];
    let report = run(&settings, &http, link, &sizes, 12 * 3600);
    assert_eq!(report.limits[..6], [12, 18, 27, 41, 62, 64]);
    assert_eq!((report.limits[79], report.limits[80]), (64, 1));
    assert_eq!((report.done, report.failed), (3000, 0));
    assert_eq!((report.retries, report.most_attempts), (34, 2));
}

/// A link of 4 KiB/s whose rate is 10 % below and above it in turn, a second
/// each, as a full link varies: the rules as specified do not let the run
/// complete. Each interval of 1.1 times the rate grows over the one before
/// by 22 %, so the limit grows by half every other second on a full link,
/// to the ceiling within 10 s, and within 30 s of each halving, 5 s of hold
/// included; the bodies then get 0.06 KiB/s and every one is cut at the
/// end of its window, once a minute. Six such waves and every read has run
/// out of retries: all 40 fail. A finding for the owner (OQ-37).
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
    assert_eq!(
        report.limits[..10],
        [12, 18, 18, 27, 27, 41, 41, 62, 62, 64]
    );
    // Cut at 60 s, held at 1, back at the ceiling 30 s later.
    assert_eq!((report.limits[60], report.limits[89]), (1, 64));
    assert_eq!((report.done, report.failed), (0, 40));
    assert_eq!((report.cut, report.most_attempts), (240, 6));
}

/// The same variation on a link of 64 KiB/s, the ceiling times the minimum
/// rate: the limit reaches the ceiling as fast, but each body still gets
/// 1 KiB/s on average, and nothing is cut.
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
    assert_eq!(report.limits[9], 64);
    assert_eq!((report.done, report.failed, report.cut), (40, 0, 0));
}

/// The same at 16 KiB/s: reads small enough to complete between two waves
/// do, the others run out of retries, 30 to 38 of 40 as they grow from
/// 100 KiB to 2 MiB.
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
    let mut failed = Vec::new();
    for size in [100 << 10, 200 << 10, 400 << 10, 2 << 20] {
        let report = run(&settings, &http, link, &vec![size; 40], 6 * 3600);
        assert_eq!(report.done + report.failed, 40);
        failed.push(report.failed);
    }
    assert_eq!(failed, [30, 34, 37, 38]);
}
