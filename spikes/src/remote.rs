//! HTTP for the P0-6 fetcher: one `ureq` agent shared by a fixed number of
//! worker threads, its connections kept open and reused, with the counters
//! of IO-13 and the retries of IO-9.
//!
//! The agent is configured against the defaults of `ureq` that work against
//! section 5.2 of the specification (see `docs/benchmarks.md`): its idle
//! pool keeps 3 connections per host, it has no timeout, it treats 4xx and
//! 5xx as errors, `read_to_vec` stops at 10 MB, and with its default
//! features it asks for gzip.

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ureq::Agent;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
};

/// Counters that the connector and the resolver update.
#[derive(Debug, Default)]
pub struct NetCounters {
    /// Connections opened: TCP and TLS handshakes completed.
    pub connections: AtomicU64,
    /// Time spent opening them, summed, in nanoseconds.
    pub connect_ns: AtomicU64,
    /// Name resolutions and their time in nanoseconds.
    pub resolves: AtomicU64,
    pub resolve_ns: AtomicU64,
}

/// `ureq`'s default connector, counted and timed. The pool calls the
/// connector only when it has no idle connection to give, so every call that
/// returns a transport is a new connection.
#[derive(Debug)]
struct CountingConnector {
    inner: DefaultConnector,
    counters: Arc<NetCounters>,
}

impl Connector<()> for CountingConnector {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let start = Instant::now();
        let out = self.inner.connect(details, chained)?;
        if out.is_some() {
            self.counters.connections.fetch_add(1, Relaxed);
            self.counters
                .connect_ns
                .fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        }
        Ok(out)
    }
}

/// `ureq`'s default resolver, counted and timed. `ureq` resolves the host
/// name for every request, also when it then reuses a pooled connection.
#[derive(Debug)]
struct CountingResolver {
    inner: DefaultResolver,
    counters: Arc<NetCounters>,
}

impl Resolver for CountingResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let start = Instant::now();
        let out = self.inner.resolve(uri, config, timeout);
        self.counters.resolves.fetch_add(1, Relaxed);
        self.counters
            .resolve_ns
            .fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        out
    }
}

/// An agent for `connections` workers, with the settings of section 5.2
/// where `ureq` has a setting for them.
pub fn agent(connections: usize, counters: Arc<NetCounters>) -> Agent {
    let config = Agent::config_builder()
        // IO-7: the idle pool holds every connection of the workers.
        .max_idle_connections(connections.max(1) * 2)
        .max_idle_connections_per_host(connections.max(1) * 2)
        .max_idle_age(Duration::from_secs(60))
        // IO-8: name resolution, connection and idle read timeouts.
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        // IO-15: the caller inspects status codes; no content encoding.
        .http_status_as_error(false)
        .accept_encoding("")
        .build();
    Agent::with_parts(
        config,
        CountingConnector {
            inner: DefaultConnector::default(),
            counters: Arc::clone(&counters),
        },
        CountingResolver {
            inner: DefaultResolver::default(),
            counters,
        },
    )
}

/// What kind of object a request fetched; counted apart (IO-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `ept.json`.
    Meta,
    /// A hierarchy file.
    Hierarchy,
    /// A tile: point data.
    Tile,
}

/// One request, retries included.
#[derive(Clone, Debug)]
pub struct Request {
    pub kind: Kind,
    /// Index of the object in the list the caller gave.
    pub index: usize,
    pub status: u16,
    pub bytes: u64,
    /// Seconds from the start of the run to the start of the last attempt.
    pub start: f64,
    /// Seconds of the last attempt to the end of the headers, and to the end
    /// of the body.
    pub headers: f64,
    pub total: f64,
    pub attempts: u32,
}

/// The shared state of a run: counters of answers, retries and throttling,
/// the requests made, and the flag that stops the workers.
pub struct Run {
    pub agent: Agent,
    pub counters: Arc<NetCounters>,
    pub start: Instant,
    pub requests: Mutex<Vec<Request>>,
    /// Answers per status code, every attempt counted; 0 counts transport
    /// errors.
    pub statuses: Mutex<Vec<(u16, u64)>>,
    pub retries: AtomicU64,
    pub throttled: AtomicU64,
    /// Answers with `Connection: close`: the server ends the connection.
    pub server_closes: AtomicU64,
    /// At this number of throttling answers (429, 503) the run stops.
    pub throttle_limit: u64,
    pub stop: AtomicBool,
    pub error: Mutex<Option<String>>,
    seed: AtomicU64,
}

/// A URL without its query string, for messages (IO-4).
pub fn without_query(url: &str) -> &str {
    url.split_once('?').map_or(url, |(u, _)| u)
}

/// Retries after a transient failure (IO-9). Every transport error counts as
/// transient here; IO-9 lists connection errors and timeouts.
const MAX_RETRIES: u32 = 5;

fn transient(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

impl Run {
    pub fn new(connections: usize, throttle_limit: u64) -> Self {
        let counters = Arc::new(NetCounters::default());
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
            | 1;
        Self {
            agent: agent(connections, Arc::clone(&counters)),
            counters,
            start: Instant::now(),
            requests: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
            retries: AtomicU64::new(0),
            throttled: AtomicU64::new(0),
            server_closes: AtomicU64::new(0),
            throttle_limit,
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
            seed: AtomicU64::new(seed),
        }
    }

    fn count_status(&self, status: u16) {
        let mut s = self.statuses.lock().unwrap();
        match s.iter_mut().find(|(c, _)| *c == status) {
            Some((_, n)) => *n += 1,
            None => s.push((status, 1)),
        }
    }

    /// A random factor in [0.5, 1.5) for the back-off (xorshift).
    fn jitter(&self) -> f64 {
        let mut x = self.seed.load(Relaxed);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed.store(x, Relaxed);
        0.5 + (x >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn fail(&self, message: String) {
        self.stop.store(true, Relaxed);
        let mut e = self.error.lock().unwrap();
        if e.is_none() {
            *e = Some(message);
        }
    }

    /// GET `url` whole, with the retries of IO-9. A status other than 200 is
    /// a failure; transient ones are retried.
    pub fn get(&self, kind: Kind, index: usize, url: &str) -> Result<Vec<u8>, String> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let started = Instant::now();
            let start = started.duration_since(self.start).as_secs_f64();
            let (status, outcome) = self.attempt(url);
            self.count_status(status);
            let (transient_failure, cause) = match outcome {
                Ok((headers, body)) if status == 200 => {
                    self.requests.lock().unwrap().push(Request {
                        kind,
                        index,
                        status,
                        bytes: body.len() as u64,
                        start,
                        headers,
                        total: started.elapsed().as_secs_f64(),
                        attempts: attempt,
                    });
                    return Ok(body);
                }
                Ok(_) => (transient(status), format!("HTTP {status}")),
                Err(e) => (true, e),
            };
            // IO-4: no query string in a message.
            let shown = without_query(url);
            let cause = cause.replace(url, shown);
            if status == 429 || status == 503 {
                let n = self.throttled.fetch_add(1, Relaxed) + 1;
                if n >= self.throttle_limit {
                    let m = format!("stopped: {n} throttling answers");
                    self.fail(m.clone());
                    return Err(m);
                }
            }
            if !transient_failure || attempt > MAX_RETRIES || self.stop.load(Relaxed) {
                return Err(format!("{shown}: {cause} after {attempt} attempts"));
            }
            self.retries.fetch_add(1, Relaxed);
            eprintln!("RETRY {shown}: {cause}, attempt {attempt}");
            let wait = 0.2 * f64::from(1u32 << (attempt - 1)) * self.jitter();
            std::thread::sleep(Duration::from_secs_f64(wait));
        }
    }

    /// One attempt: the status, then the time to the headers and the body,
    /// or the transport error.
    fn attempt(&self, url: &str) -> (u16, Result<(f64, Vec<u8>), String>) {
        let started = Instant::now();
        let mut response = match self.agent.get(url).call() {
            Ok(r) => r,
            Err(e) => return (0, Err(e.to_string())),
        };
        let headers = started.elapsed().as_secs_f64();
        let status = response.status().as_u16();
        if response
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("close"))
        {
            self.server_closes.fetch_add(1, Relaxed);
        }
        let expected = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok());
        let mut body = Vec::with_capacity(expected.unwrap_or(0));
        // `as_reader` has no size limit, unlike `read_to_vec` (IO-15).
        if let Err(e) = response.body_mut().as_reader().read_to_end(&mut body) {
            return (status, Err(e.to_string()));
        }
        if let Some(n) = expected
            && n != body.len()
        {
            return (status, Err(format!("{} bytes of {n}", body.len())));
        }
        (status, Ok((headers, body)))
    }

    /// Fetches the objects of `urls` with `workers` threads, which take the
    /// next object in order. Before each request a worker calls `admit`,
    /// which may block; each body goes to `deliver`. Returns false when the
    /// run was stopped.
    pub fn fetch_all(
        &self,
        kind: Kind,
        urls: &[String],
        workers: usize,
        admit: &(dyn Fn() + Sync),
        deliver: &(dyn Fn(usize, Vec<u8>) + Sync),
    ) -> bool {
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..workers.min(urls.len()).max(1) {
                s.spawn(|| {
                    loop {
                        if self.stop.load(Relaxed) {
                            break;
                        }
                        let i = next.fetch_add(1, Relaxed);
                        if i >= urls.len() {
                            break;
                        }
                        admit();
                        match self.get(kind, i, &urls[i]) {
                            Ok(body) => deliver(i, body),
                            Err(e) => {
                                self.fail(e);
                                break;
                            }
                        }
                    }
                });
            }
        });
        !self.stop.load(Relaxed)
    }
}

/// User and system CPU time of this process, all threads, exited ones
/// included, from `/proc/self/stat` (clock ticks of 10 ms).
pub fn process_cpu() -> (f64, f64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // Fields after the command name, which is in parentheses.
    let rest = stat.rsplit_once(')').map_or("", |(_, r)| r);
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    // utime and stime are fields 14 and 15 of the line, 12 and 13 here.
    (ticks(11) / 100.0, ticks(12) / 100.0)
}

/// The value below which a share `q` of the sorted values lie (nearest
/// rank).
pub fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let i = ((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len()) - 1;
    sorted[i]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantiles() {
        let v: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(quantile(&v, 0.5), 5.0);
        assert_eq!(quantile(&v, 0.9), 9.0);
        assert_eq!(quantile(&v, 1.0), 10.0);
        assert_eq!(quantile(&v, 0.0), 1.0);
    }

    #[test]
    fn messages_have_no_query() {
        assert_eq!(
            without_query("https://h/a/ept.json?sig=x&t=1"),
            "https://h/a/ept.json"
        );
        assert_eq!(
            without_query("https://h/a/ept.json"),
            "https://h/a/ept.json"
        );
    }

    #[test]
    fn transient_statuses() {
        for s in [408, 429, 500, 502, 503, 504] {
            assert!(transient(s));
        }
        for s in [200, 206, 301, 403, 404] {
            assert!(!transient(s));
        }
    }
}
