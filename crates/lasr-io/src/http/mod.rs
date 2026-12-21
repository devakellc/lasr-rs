//! The HTTP client of remote byte sources, on `ureq` 3.6 (feature `remote`).
//!
//! It implements IO-7 (connections kept open and reused, an idle pool as
//! large as the ceiling of IO-6), IO-8 (timeouts), IO-15 (no content
//! encoding, status codes inspected here, `Range` checked, redirects
//! followed for plain URLs, no limit on the size of an answer), IO-16
//! (proxies and trusted roots, in submodules), the count of connections
//! opened of IO-13, and the URLs of IO-3 and IO-4.
//!
//! A request blocks the thread that makes it and is tried once: the I/O
//! threads, the limit of requests in flight, the retries and the counters
//! of requests belong to the scheduler (IO-6, IO-9, IO-13), which uses this
//! client from as many threads as it likes. Every failure says what kind it
//! is ([`Failure`]) so that the scheduler can treat each as IO-6 and IO-9 say.
//!
//! What `ureq` does by default and this client changes, from the source of
//! `ureq` 3.6.0 (`docs/benchmarks.md`, P0-6): an idle pool of 3 connections
//! per host and 10 in all; no timeout; 4xx and 5xx turned into errors; up to
//! 10 redirects followed with one proxy chosen for the first URL; one proxy
//! from the environment for every scheme; the roots of `webpki-roots` only.
//! The 10 MB limit of `read_to_vec` is avoided by reading the body as a
//! stream, and the `gzip` feature, which would decode answers whatever was
//! asked, is not compiled in.

mod proxy;
mod roots;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ureq::Agent;
use ureq::config::Config;
use ureq::http::{StatusCode, Uri, header};
use ureq::tls::TlsConfig;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{ConnectionDetails, Connector, DefaultConnector, Transport};

use crate::env::Environment;
use crate::error::{Error, Failure};
use crate::location::{Location, Url};
use crate::settings::HttpSettings;
use crate::source::ByteSource;

use self::proxy::Proxies;

#[cfg(test)]
#[path = "../../tests/test_server/mod.rs"]
mod test_server;

/// The most redirects followed for one request. `ureq`'s default.
const MAX_REDIRECTS: u32 = 10;

/// The most bytes reserved ahead of an answer, whatever its headers
/// announce; a longer body grows the buffer as it arrives.
const MAX_RESERVED: u64 = 64 << 20;

/// The most bytes of an answer that is not used, such as an error page,
/// read so that its connection can be reused; a longer one closes it.
const MAX_DRAINED: u64 = 64 << 10;

/// What a successful request returns.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    /// The bytes asked for, clamped to the end of the object.
    pub bytes: Vec<u8>,
    /// The length of the object, from `Content-Range` or from the body of
    /// a whole object, when the server gave it (IO-1).
    pub length: Option<u64>,
}

/// How a request deviates from a plain GET: what S3 needs (P1-6).
#[derive(Clone, Debug)]
pub(crate) struct RequestOptions {
    /// Follow redirects: yes for plain URLs, never for a signed request
    /// (IO-15).
    pub(crate) follow_redirects: bool,
    /// Use the proxy that the environment gives for the URL: never for the
    /// credential endpoints of IO-19 (IO-16).
    pub(crate) use_proxy: bool,
    /// Headers to send, such as those of a signature, computed for each
    /// attempt. They are not sent again after a redirect.
    pub(crate) headers: Vec<(String, String)>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            follow_redirects: true,
            use_proxy: true,
            headers: Vec::new(),
        }
    }
}

/// An HTTP client shared by every remote source of a run, and by any number
/// of threads. It keeps connections open across requests (IO-7) and counts
/// those it opens, per host (IO-13).
pub struct HttpClient {
    agent: Agent,
    proxies: Proxies,
    opened: Arc<Mutex<BTreeMap<String, u64>>>,
}

impl HttpClient {
    /// A client with `settings`, and with the proxies and the trusted
    /// certificates that `env` gives (IO-16). It reads the certificate
    /// bundles that `env` names; a bundle that cannot be read, or a proxy
    /// variable that does not hold a proxy URL, is an error that names it.
    pub fn new(settings: &HttpSettings, env: &Environment) -> Result<Self, Error> {
        let proxies = Proxies::from_env(env)?;
        let (roots, _) = roots::trusted_roots(env)?;
        // Building a configuration makes `ureq` read the proxy variables of
        // the process, which cannot be avoided; the proxy it finds is
        // replaced here and never used.
        let config = Config::builder()
            .proxy(None)
            .tls_config(TlsConfig::builder().root_certs(roots).build())
            .http_status_as_error(false)
            .max_redirects(0)
            .accept_encoding("identity")
            .timeout_resolve(Some(settings.resolve_timeout))
            .timeout_connect(Some(settings.connect_timeout))
            .timeout_per_read(Some(settings.read_timeout))
            .timeout_per_write(Some(settings.read_timeout))
            .max_idle_connections(settings.idle_connections)
            .max_idle_connections_per_host(settings.idle_connections)
            .build();
        let opened = Arc::new(Mutex::new(BTreeMap::new()));
        let connector = CountingConnector {
            inner: DefaultConnector::default(),
            opened: Arc::clone(&opened),
        };
        Ok(Self {
            agent: Agent::with_parts(config, connector, DefaultResolver::default()),
            proxies,
            opened,
        })
    }

    /// GETs `range` of `url`, or the whole object when `range` is `None`,
    /// in one attempt. An empty range makes no request.
    ///
    /// The answer to a ranged request must be 206 with a `Content-Range`
    /// that starts where the range does; a range that runs past the end of
    /// the object is answered up to the end, and one that starts at or after
    /// it with no bytes (416). A 200 answer to a ranged request is accepted
    /// only when the range starts at 0 and the whole object, of a known
    /// length, fits in it: the whole object was then asked for (IO-15).
    pub fn get(&self, url: &Url, range: Option<Range<u64>>) -> Result<Answer, Error> {
        self.get_with(url, range, &RequestOptions::default())
    }

    /// [`HttpClient::get`] with the deviations of `options`.
    pub(crate) fn get_with(
        &self,
        url: &Url,
        range: Option<Range<u64>>,
        options: &RequestOptions,
    ) -> Result<Answer, Error> {
        if let Some(range) = &range
            && range.end <= range.start
        {
            return Ok(Answer {
                bytes: Vec::new(),
                length: None,
            });
        }
        let fail = |failure, cause| Error::Request {
            url: Box::new(url.clone()),
            range: range.clone(),
            failure,
            cause,
        };
        let mut target = url.clone();
        let mut headers = options.headers.as_slice();
        let mut hops = 0;
        loop {
            let outcome = self.attempt(&target, range.as_ref(), headers, options.use_proxy);
            let after = |cause: String| match hops {
                0 => cause,
                _ => format!("{cause} (after a redirect to {target})"),
            };
            match outcome {
                Ok(Outcome::Answer(answer)) => return Ok(answer),
                Ok(Outcome::Redirect(status, location)) => {
                    let status = status_text(status);
                    if !options.follow_redirects {
                        let cause = format!("the server redirected the request ({status})");
                        return Err(fail(Failure::Final, after(cause)));
                    }
                    if hops == MAX_REDIRECTS {
                        let cause = format!("more than {MAX_REDIRECTS} redirects");
                        return Err(fail(Failure::Final, after(cause)));
                    }
                    let Some(location) = location else {
                        let cause = format!("a redirect ({status}) without Location");
                        return Err(fail(Failure::Final, after(cause)));
                    };
                    target = target.redirect(&location).map_err(|_| {
                        let cause = format!("a redirect ({status}) to an invalid URL");
                        fail(Failure::Final, after(cause))
                    })?;
                    headers = &[];
                    hops += 1;
                }
                Err((failure, cause)) => return Err(fail(failure, after(cause))),
            }
        }
    }

    /// One request, without following a redirect.
    fn attempt(
        &self,
        url: &Url,
        range: Option<&Range<u64>>,
        headers: &[(String, String)],
        use_proxy: bool,
    ) -> Result<Outcome, (Failure, String)> {
        let mut request = self.agent.get(url.request_uri());
        if let Some(range) = range {
            let value = format!("bytes={}-{}", range.start, range.end - 1);
            request = request.header(header::RANGE, value);
        }
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let proxy = if use_proxy {
            self.proxies.for_url(url)
        } else {
            None
        };
        let response = match proxy {
            // A configuration for this request alone, a copy of the agent's
            // with a proxy. Its connections share the pool, where the proxy
            // is part of the key.
            Some(proxy) => request.config().proxy(Some(proxy.clone())).build().call(),
            None => request.call(),
        }
        .map_err(classify)?;

        let status = response.status().as_u16();
        let headers = response.headers();
        let content_length = header_value(headers, header::CONTENT_LENGTH)
            .and_then(|value| value.trim().parse::<u64>().ok());
        let content_range = header_value(headers, header::CONTENT_RANGE).map(str::to_string);
        let location = header_value(headers, header::LOCATION).map(str::to_string);
        let body = response.into_body();
        let final_failure = |cause: &str| (Failure::Final, cause.to_string());

        match (status, range) {
            (206, Some(range)) => {
                let content_range = content_range
                    .as_deref()
                    .and_then(ContentRange::parse)
                    .ok_or_else(|| final_failure("a 206 answer without a valid Content-Range"))?;
                let ContentRange::Bytes { first, last, total } = content_range else {
                    return Err(final_failure("a 206 answer without a range of bytes"));
                };
                // The range asked for, clamped to the object when its length
                // is given. Without the length, a shorter answer may end at
                // the end of the object and is taken as such.
                let expected_last = total.map_or(range.end, |t| range.end.min(t)) - 1;
                let shorter = last < expected_last && total.is_some();
                if first != range.start || last > expected_last || shorter {
                    return Err(final_failure(
                        "the server answered another range than asked",
                    ));
                }
                let bytes = read_body(body, last - first + 1)?;
                if bytes.len() as u64 != last - first + 1 {
                    return Err((
                        Failure::ConnectionLost,
                        "the answer is shorter than its Content-Range".to_string(),
                    ));
                }
                Ok(Outcome::Answer(Answer {
                    bytes,
                    length: total,
                }))
            }
            (200, Some(range)) => match content_length {
                Some(length) if range.start == 0 && length <= range.end => {
                    let bytes = read_body(body, length)?;
                    Ok(Outcome::Answer(Answer {
                        length: Some(bytes.len() as u64),
                        bytes,
                    }))
                }
                // The body is not read: it may be large, and the connection
                // is closed instead.
                _ => Err(final_failure(
                    "the server ignores Range: it answered 200 with the whole object",
                )),
            },
            (416, Some(range)) => {
                drain(body);
                match content_range.as_deref().and_then(ContentRange::parse) {
                    Some(ContentRange::Unsatisfied { total }) if range.start >= total => {
                        Ok(Outcome::Answer(Answer {
                            bytes: Vec::new(),
                            length: Some(total),
                        }))
                    }
                    _ => Err(final_failure(
                        "the server answered 416 to a range that it does not show to be \
                         past the end of the object",
                    )),
                }
            }
            (200, None) => {
                let bytes = read_body(body, content_length.unwrap_or(0))?;
                Ok(Outcome::Answer(Answer {
                    length: Some(bytes.len() as u64),
                    bytes,
                }))
            }
            (206, None) => Err(final_failure("a 206 answer to a request without Range")),
            (301 | 302 | 303 | 307 | 308, _) => {
                drain(body);
                Ok(Outcome::Redirect(status, location))
            }
            _ => {
                drain(body);
                Err((
                    status_failure(status),
                    format!("the server answered {}", status_text(status)),
                ))
            }
        }
    }

    /// The connections opened so far, per host and port, `host:port`; the
    /// connection to a proxy is counted for the host it reaches (IO-13).
    pub fn connections_opened(&self) -> BTreeMap<String, u64> {
        self.opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The variable whose proxy serves `url`, `None` for a direct
    /// connection.
    #[cfg(test)]
    fn proxy_variable(&self, url: &Url) -> Option<&'static str> {
        self.proxies.variable_for(url)
    }
}

impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("proxies", &self.proxies)
            .finish_non_exhaustive()
    }
}

/// What one request without redirect gives.
enum Outcome {
    Answer(Answer),
    /// A redirect status and its `Location`.
    Redirect(u16, Option<String>),
}

/// A `Content-Range` header of RFC 9110: `bytes first-last/total`, the total
/// being `*` when unknown, or `bytes */total` for a range not satisfiable.
#[derive(Debug, PartialEq, Eq)]
enum ContentRange {
    Bytes {
        first: u64,
        last: u64,
        total: Option<u64>,
    },
    Unsatisfied {
        total: u64,
    },
}

impl ContentRange {
    fn parse(value: &str) -> Option<Self> {
        let rest = value.trim().strip_prefix("bytes")?.trim_start();
        let (range, total) = rest.split_once('/')?;
        let total = match total.trim() {
            "*" => None,
            digits => Some(digits.parse().ok()?),
        };
        if range.trim() == "*" {
            return total.map(|total| Self::Unsatisfied { total });
        }
        let (first, last) = range.trim().split_once('-')?;
        let (first, last): (u64, u64) = (first.parse().ok()?, last.parse().ok()?);
        let consistent = first <= last && total.is_none_or(|total| last < total);
        consistent.then_some(Self::Bytes { first, last, total })
    }
}

fn header_value(headers: &ureq::http::HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// Reads a body to its end, with no limit on its size (IO-15). `expected`
/// only sizes the buffer.
fn read_body(body: ureq::Body, expected: u64) -> Result<Vec<u8>, (Failure, String)> {
    let reserved = usize::try_from(expected.min(MAX_RESERVED)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(reserved);
    body.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|error| classify(ureq::Error::from(error)))?;
    Ok(bytes)
}

/// Reads a short unused body so that its connection goes back to the pool.
fn drain(body: ureq::Body) {
    let _ = io::copy(&mut body.into_reader().take(MAX_DRAINED), &mut io::sink());
}

/// The kind of failure of a status that is not a success (IO-9, IO-17).
fn status_failure(status: u16) -> Failure {
    match status {
        429 | 503 => Failure::Throttled,
        408 | 500 | 502 | 504 => Failure::TransientStatus,
        404 | 410 => Failure::NotFound,
        _ => Failure::Final,
    }
}

fn status_text(status: u16) -> String {
    match StatusCode::from_u16(status)
        .ok()
        .and_then(|code| code.canonical_reason())
    {
        Some(reason) => format!("{status} {reason}"),
        None => status.to_string(),
    }
}

/// The kind of failure of a `ureq` error, and a description of it that holds
/// no URL, query string or header value (IO-4): errors of `ureq` that carry
/// such text are described in fixed words.
fn classify(error: ureq::Error) -> (Failure, String) {
    use ureq::Error as E;
    match error {
        E::Timeout(timeout) => {
            let phase = match timeout {
                ureq::Timeout::Resolve => "resolving the host name",
                ureq::Timeout::Connect => "opening the connection",
                ureq::Timeout::PerWrite | ureq::Timeout::SendRequest | ureq::Timeout::SendBody => {
                    "sending the request"
                }
                _ => "waiting for the answer",
            };
            (Failure::Timeout, format!("timed out {phase}"))
        }
        // rustls reports a failed handshake, a certificate that is not
        // trusted among them, as invalid data wrapping its own error, whose
        // text names the certificate's fault and hosts, never a URL.
        E::Io(error) if error.kind() == io::ErrorKind::InvalidData => {
            let cause = error
                .get_ref()
                .map_or_else(|| error.kind().to_string(), ToString::to_string);
            (Failure::Final, format!("TLS: {cause}"))
        }
        E::Io(error) => {
            let failure = match error.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Failure::Timeout,
                io::ErrorKind::ConnectionRefused
                | io::ErrorKind::HostUnreachable
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::NetworkDown
                | io::ErrorKind::AddrNotAvailable => Failure::ConnectFailed,
                _ => Failure::ConnectionLost,
            };
            let cause = match error.raw_os_error() {
                Some(code) => format!("{} (os error {code})", error.kind()),
                None => error.kind().to_string(),
            };
            (failure, cause)
        }
        E::HostNotFound => (Failure::ConnectFailed, "the host name was not found".into()),
        E::ConnectionFailed => (Failure::ConnectFailed, "the connection failed".into()),
        // Its text is fixed by `ureq` and holds the status of the proxy only.
        E::ConnectProxyFailed(reason) => (Failure::ConnectFailed, reason),
        E::BodyStalled => (Failure::ConnectionLost, "the answer stalled".into()),
        E::Rustls(error) => (Failure::Final, format!("TLS: {error}")),
        E::Tls(reason) => (Failure::Final, format!("TLS: {reason}")),
        E::Protocol(_) => (Failure::Final, "the answer is not valid HTTP/1.1".into()),
        E::LargeResponseHeader(..) => (
            Failure::Final,
            "the headers of the answer are too large".into(),
        ),
        E::BadUri(_) | E::Http(_) | E::RequireHttpsOnly(_) => {
            (Failure::Final, "the URL cannot be requested".into())
        }
        _ => (Failure::Final, "the HTTP client failed".into()),
    }
}

/// `ureq`'s connector, counting the connections it opens. `ureq` calls the
/// connector only when its pool has no idle connection for the request, so
/// each transport it returns is a new connection.
///
/// To reach a CONNECT proxy, `ureq` calls the connector again from inside
/// that call, on the same thread, for the connection to the proxy, which
/// then carries the tunnel. Only the outer call is counted, so a connection
/// through a proxy counts once, for the host it reaches.
#[derive(Debug)]
struct CountingConnector {
    inner: DefaultConnector,
    opened: Arc<Mutex<BTreeMap<String, u64>>>,
}

thread_local! {
    /// How deep the current thread is in calls of a counting connector.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Leaves one level of [`DEPTH`] when dropped, also on unwinding.
struct Leave;

impl Drop for Leave {
    fn drop(&mut self) {
        DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

impl Connector<()> for CountingConnector {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let outer = DEPTH.with(|depth| {
            depth.set(depth.get() + 1);
            depth.get() == 1
        });
        let _leave = Leave;
        let transport = self.inner.connect(details, chained)?;
        if outer && transport.is_some() {
            let key = host_key(details.uri);
            *self
                .opened
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(key)
                .or_default() += 1;
        }
        Ok(transport)
    }
}

/// `host:port` of a URI, with the default port of its scheme.
fn host_key(uri: &Uri) -> String {
    let host = uri.host().unwrap_or_default().to_ascii_lowercase();
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("https") {
            443
        } else {
            80
        });
    format!("{host}:{port}")
}

/// An `http` or `https` object, read through the HTTP client (IO-1). Each
/// read is one request; its length is learned from the first answer that
/// gives it, never from a request of its own.
pub struct HttpObject {
    client: Arc<HttpClient>,
    location: Location,
    url: Url,
    length: OnceLock<u64>,
}

impl HttpObject {
    /// The object at `url`, read with `client`. Nothing is requested yet.
    pub fn new(client: Arc<HttpClient>, url: Url) -> Self {
        Self {
            client,
            location: Location::Http(url.clone()),
            url,
            length: OnceLock::new(),
        }
    }

    fn learn(&self, length: Option<u64>) {
        if let Some(length) = length {
            let _ = self.length.set(length);
        }
    }
}

impl ByteSource for HttpObject {
    fn location(&self) -> &Location {
        &self.location
    }

    fn length(&self) -> Option<u64> {
        self.length.get().copied()
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        // With the length known, nothing past the end is asked for.
        let range = match self.length() {
            Some(length) => range.start.min(length)..range.end.min(length),
            None => range,
        };
        if range.end <= range.start {
            return Ok(Vec::new());
        }
        let answer = self.client.get(&self.url, Some(range))?;
        self.learn(answer.length);
        Ok(answer.bytes)
    }

    fn read_all(&self) -> Result<Vec<u8>, Error> {
        let answer = self.client.get(&self.url, None)?;
        self.learn(answer.length);
        Ok(answer.bytes)
    }
}

impl fmt::Debug for HttpObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpObject")
            .field("url", &self.url)
            .field("length", &self.length.get())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{Fault, TestServer};
    use super::*;

    fn client(env: &[(&str, &str)]) -> HttpClient {
        HttpClient::new(
            &HttpSettings::default(),
            &Environment::from_pairs(env.iter().copied()),
        )
        .unwrap()
    }

    #[test]
    fn content_range_headers() {
        let cases = [
            (
                "bytes 0-99/1000",
                Some(ContentRange::Bytes {
                    first: 0,
                    last: 99,
                    total: Some(1000),
                }),
            ),
            (
                "bytes 5-5/*",
                Some(ContentRange::Bytes {
                    first: 5,
                    last: 5,
                    total: None,
                }),
            ),
            (
                "bytes */1000",
                Some(ContentRange::Unsatisfied { total: 1000 }),
            ),
            ("bytes 10-5/100", None),
            ("bytes 0-100/100", None),
            ("bytes */*", None),
            ("items 0-1/2", None),
            ("bytes 0-x/2", None),
        ];
        for (value, expected) in cases {
            assert_eq!(ContentRange::parse(value), expected, "{value}");
        }
    }

    #[test]
    fn statuses_are_classified_as_io9_and_io17_need() {
        for (status, failure) in [
            (429, Failure::Throttled),
            (503, Failure::Throttled),
            (408, Failure::TransientStatus),
            (500, Failure::TransientStatus),
            (502, Failure::TransientStatus),
            (504, Failure::TransientStatus),
            (404, Failure::NotFound),
            (410, Failure::NotFound),
            (400, Failure::Final),
            (403, Failure::Final),
            (501, Failure::Final),
        ] {
            assert_eq!(status_failure(status), failure, "{status}");
        }
    }

    #[test]
    fn settings_reach_the_agent() {
        let settings = HttpSettings {
            resolve_timeout: std::time::Duration::from_secs(1),
            connect_timeout: std::time::Duration::from_secs(2),
            read_timeout: std::time::Duration::from_secs(3),
            idle_connections: 5,
        };
        let client = HttpClient::new(&settings, &Environment::default()).unwrap();
        let config = client.agent.config();
        let timeouts = config.timeouts();
        assert_eq!(timeouts.resolve, Some(settings.resolve_timeout));
        assert_eq!(timeouts.connect, Some(settings.connect_timeout));
        assert_eq!(config.timeout_per_read(), Some(settings.read_timeout));
        assert_eq!(config.timeout_per_write(), Some(settings.read_timeout));
        assert_eq!(config.max_idle_connections(), 5);
        assert_eq!(config.max_idle_connections_per_host(), 5);
        assert_eq!(config.max_redirects(), 0);
        assert!(!config.http_status_as_error());
        assert!(config.proxy().is_none());
    }

    /// The credential endpoints of IO-19 are asked for without proxy: with a
    /// proxy for every scheme, such a request goes straight to the server
    /// and the proxy sees nothing.
    #[test]
    fn requests_without_proxy_never_reach_the_proxy() {
        let server = TestServer::start();
        server.put("/credentials", b"{}".to_vec());
        let proxy = TestServer::start();
        let proxy_url = proxy.url("");
        let client = client(&[("ALL_PROXY", proxy_url.as_str())]);
        let url = Url::parse(&server.url("/credentials")).unwrap();
        assert_eq!(client.proxy_variable(&url), Some("ALL_PROXY"));
        let direct = RequestOptions {
            use_proxy: false,
            ..RequestOptions::default()
        };
        let answer = client.get_with(&url, None, &direct).unwrap();
        assert_eq!(answer.bytes, b"{}");
        assert_eq!(proxy.connections(), 0);
        assert!(proxy.seen().is_empty());
        assert_eq!(server.seen().len(), 1);
        // The same request with the proxy goes through it.
        client.get(&url, None).unwrap();
        assert_eq!(proxy.seen().len(), 1);
        assert_eq!(proxy.seen()[0].method, "CONNECT");
    }

    /// A signed request is never redirected (IO-15): the redirect is an error
    /// that says so, and the target is not asked for. Its headers are sent.
    #[test]
    fn signed_requests_do_not_follow_redirects() {
        let server = TestServer::start();
        server.put("/moved", b"x".to_vec());
        server.faults("/object", [Fault::Redirect(307, "/moved".into())]);
        let client = client(&[]);
        let url = Url::parse(&server.url("/object")).unwrap();
        let signed = RequestOptions {
            follow_redirects: false,
            headers: vec![("Authorization".into(), "AWS4-HMAC-SHA256 x".into())],
            ..RequestOptions::default()
        };
        let error = client.get_with(&url, Some(0..1), &signed).unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final));
        assert!(error.to_string().contains("redirected"), "{error}");
        let seen = server.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].header("authorization"), Some("AWS4-HMAC-SHA256 x"));
    }

    /// Extra headers are not sent again to the target of a redirect.
    #[test]
    fn extra_headers_are_not_sent_after_a_redirect() {
        let server = TestServer::start();
        server.put("/moved", b"x".to_vec());
        server.faults("/object", [Fault::Redirect(302, "/moved".into())]);
        let client = client(&[]);
        let url = Url::parse(&server.url("/object")).unwrap();
        let options = RequestOptions {
            headers: vec![("X-Secret".into(), "1".into())],
            ..RequestOptions::default()
        };
        client.get_with(&url, None, &options).unwrap();
        let seen = server.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].header("x-secret"), Some("1"));
        assert_eq!(seen[1].header("x-secret"), None);
    }
}
