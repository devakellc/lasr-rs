//! The HTTP client of remote byte sources, on `ureq` 3.6 (feature `remote`).
//!
//! It implements IO-7 (connections kept open and reused, an idle pool as
//! large as the ceiling of IO-6), IO-8 with D33 (timeouts, and the bounds of
//! a body measured on the network, in `meter`), IO-15 (no content encoding,
//! status codes
//! inspected here, `Range` checked, the body bounded by what was asked, the
//! range or the most bytes of a whole object, redirects followed for plain
//! URLs),
//! IO-16 (proxies and trusted roots, in submodules), the count of
//! connections opened of IO-13, and the URLs of IO-1, IO-3 and IO-4.
//!
//! A request blocks the thread that makes it and is tried once: the I/O
//! threads, the limit of requests in flight, the retries and the counters
//! of requests belong to the scheduler (IO-6, IO-9, IO-13), which uses this
//! client from as many threads as it likes. Every failure says what kind it
//! is ([`Failure`]) so that the scheduler can treat each as IO-6 and IO-9 say.
//! An [`Observer`] learns of each request sent and of the bytes of a body as
//! they are read, which the rate of IO-6 and the counters of IO-13 need
//! before the body is complete; [`HttpClient::shutdown`] interrupts the
//! requests in flight when a run is cancelled (EN-43).
//!
//! What `ureq` does by default and this client changes, from the source of
//! `ureq` 3.6.0 (`docs/benchmarks.md`, P0-6): an idle pool of 3 connections
//! per host and 10 in all; no timeout; 4xx and 5xx turned into errors; up to
//! 10 redirects followed with one proxy chosen for the first URL; one proxy
//! from the environment for every scheme; the roots of `webpki-roots` only;
//! a name that does not resolve reported as an I/O error of no kind. The
//! 10 MB limit of `read_to_vec` is avoided by reading the body as a stream,
//! and the `gzip` feature, which would decode answers whatever was asked,
//! is not compiled in.

mod body;
mod endpoint;
mod meter;
mod proxy;
mod roots;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::net::IpAddr;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use ureq::Agent;
use ureq::config::Config;
use ureq::http::{HeaderMap, StatusCode, Uri, header};
use ureq::tls::TlsConfig;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    ConnectProxyConnector, ConnectionDetails, Connector, NextTimeout, RustlsConnector, TcpConnector,
};

use crate::batch::Asked;
use crate::env::Environment;
use crate::error::{Error, Failure};
use crate::location::{Location, Url};
use crate::s3::MAX_REFUSAL;
use crate::settings::HttpSettings;
use crate::source::ByteSource;

pub use self::endpoint::EndpointClient;
#[cfg(test)]
pub(crate) use self::meter::RateGuard;
use self::meter::{Call, Clock, Limits, MeteringConnector};
use self::proxy::Proxies;

#[cfg(test)]
#[path = "../../tests/test_server/mod.rs"]
pub(crate) mod test_server;

/// The most redirects followed for one request. `ureq`'s default.
const MAX_REDIRECTS: u32 = 10;

/// The most bytes of an answer that is not used, such as an error page,
/// read so that its connection can be reused; a longer one closes it.
const MAX_DRAINED: u64 = 64 << 10;

/// What a successful request returns.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    /// The bytes asked for, clamped to the end of the object.
    pub bytes: Vec<u8>,
    /// The length of the object when the answer gives it (IO-1): the total
    /// of `Content-Range`, or the length of a whole object whose end the
    /// answer marks with `Content-Length` or chunks. A whole object whose
    /// end is only the end of the connection gives none (IO-15).
    pub length: Option<u64>,
    /// Whether a redirect led to the answer (IO-15).
    pub redirected: bool,
    /// What the answer says of the version of the object that it sends.
    pub(crate) stamp: Stamp,
}

/// What an answer says of the version of its object, to be told from another
/// (D219): its `ETag` and its `Last-Modified`, none where it has none. Hashes
/// of them, so that ten thousand are small whatever servers send.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Stamp {
    tag: Option<u64>,
    /// Whether the tag promises the same bytes, and not only the same content.
    strong: bool,
    modified: Option<u64>,
}

impl Stamp {
    /// The stamp of these headers. A weak tag, `W/"..."`, has the text of the
    /// strong one, as HTTP compares the tags of a GET (RFC 9110, section
    /// 8.8.3.2): the same server may send either for one file.
    pub(crate) fn of(tag: Option<&str>, modified: Option<&str>) -> Self {
        let hash = |text: &str| {
            let mut hasher = DefaultHasher::new();
            hasher.write(text.as_bytes());
            hasher.finish()
        };
        let given = |text: Option<&str>| {
            text.map(str::trim)
                .filter(|text| !text.is_empty())
                .map(hash)
        };
        let text = tag.map(|tag| tag.trim().trim_start_matches("W/"));
        let tag_of = given(text);
        Self {
            tag: tag_of,
            strong: tag_of.is_some() && tag.map(|tag| tag.trim().starts_with("W/")) == Some(false),
            modified: given(modified),
        }
    }

    /// Whether the two are of two versions: both have a tag, or a date, and it
    /// is not the same. What only one of them has says nothing; and two strong
    /// tags that are the same promise the same bytes, whatever the dates are.
    pub(crate) fn differs(self, other: Self) -> bool {
        let (tag, modified) = self.changed(other);
        !self.is_strongly(other) && (tag || modified)
    }

    /// Whether both have a tag, and a date, that is not the same.
    pub(crate) fn changed(self, other: Self) -> (bool, bool) {
        let differ = |a: Option<u64>, b: Option<u64>| a.zip(b).is_some_and(|(a, b)| a != b);
        (
            differ(self.tag, other.tag),
            differ(self.modified, other.modified),
        )
    }

    fn is_strongly(self, other: Self) -> bool {
        self.strong && other.strong && self.tag == other.tag
    }

    /// Whether the version named so is certainly also the one that `other`
    /// names: all that `other` has is here, and the same, or their strong tags
    /// are.
    pub(crate) fn names(self, other: Self) -> bool {
        let holds = |a: Option<u64>, b: Option<u64>| b.is_none() || a == b;
        self.is_strongly(other)
            || holds(self.tag, other.tag) && holds(self.modified, other.modified)
    }

    /// Whether both have a tag, or both a date.
    pub(crate) fn compares(self, other: Self) -> bool {
        self.tag.is_some() && other.tag.is_some()
            || self.modified.is_some() && other.modified.is_some()
    }

    /// Whether both have the same tag, and the same date.
    pub(crate) fn shares(self, other: Self) -> (bool, bool) {
        let same = |a: Option<u64>, b: Option<u64>| a.is_some() && a == b;
        (
            same(self.tag, other.tag),
            same(self.modified, other.modified),
        )
    }

    /// The part of it that `other` has too, the tag and the date each only when
    /// it `counts`.
    pub(crate) fn within(self, other: Self, counts: (bool, bool)) -> Self {
        let (has_tag, has_date) = (other.tag.is_some(), other.modified.is_some());
        let tag = self.tag.filter(|_| has_tag && counts.0);
        Self {
            tag,
            strong: self.strong && tag.is_some(),
            modified: self.modified.filter(|_| has_date && counts.1),
        }
    }
}

/// How a request deviates from a plain GET: what S3 needs (P1-6).
#[derive(Clone)]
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
    /// Ask a cache on the way for what its origin has now, and not for what it
    /// kept: `Cache-Control: no-cache` (RFC 9111, section 5.2.1.4), in no
    /// signature, and sent again after a redirect.
    pub(crate) fresh: bool,
    /// Give an answer that refuses the request, a redirect that is not
    /// followed among them, as [`Reply::Refused`] instead of an error: S3
    /// says there why, and which region a bucket is in (IO-21).
    pub(crate) keep_refusals: bool,
}

/// What a request that keeps its refusals gives.
#[derive(Debug)]
pub(crate) enum Reply {
    /// The bytes asked for.
    Answer(Answer),
    /// The server refused.
    Refused(Refused),
}

/// An answer that refuses a request. Its header and its body are what the
/// server chose to send, a session token it was sent among them: `Debug`
/// shows neither.
pub(crate) struct Refused {
    pub(crate) status: u16,
    /// The header `x-amz-bucket-region`.
    pub(crate) bucket_region: Option<String>,
    /// The body, at most [`MAX_REFUSAL`] bytes of it, empty when it did not
    /// arrive whole or in time.
    pub(crate) body: Vec<u8>,
}

impl Refused {
    /// The kind of failure, by the status (IO-9).
    pub(crate) fn failure(&self) -> Failure {
        status_failure(self.status)
    }

    /// The status and its usual reason, `403 Forbidden`.
    pub(crate) fn status_text(&self) -> String {
        status_text(self.status)
    }
}

impl fmt::Debug for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Refused")
            .field("status", &self.status)
            .field("has_region", &self.bucket_region.is_some())
            .field("body", &self.body.len())
            .finish()
    }
}

/// Shows the names of the headers alone: a signature and a session token are
/// among their values.
impl fmt::Debug for RequestOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("RequestOptions")
            .field("follow_redirects", &self.follow_redirects)
            .field("use_proxy", &self.use_proxy)
            .field("headers", &names)
            .field("fresh", &self.fresh)
            .field("keep_refusals", &self.keep_refusals)
            .finish()
    }
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            follow_redirects: true,
            use_proxy: true,
            headers: Vec::new(),
            fresh: false,
            keep_refusals: false,
        }
    }
}

/// What the scheduler learns of a call while it runs: the requests it sends
/// and the bytes of the bodies it reads, as they arrive.
pub(crate) trait Observer {
    /// A request is about to be sent: an attempt, or a redirect followed.
    fn sent(&self);
    /// The server answered a request sent, whatever it said: with any status,
    /// or with what is no HTTP. A redirect is an answer until it is followed,
    /// which [`led_on`](Self::led_on) tells.
    fn replied(&self);
    /// No connection could be opened for a reason of this machine, which says
    /// nothing of the server.
    fn not_sent(&self);
    /// A redirect is followed: what comes next is of the server it leads to.
    fn led_on(&self);
    /// `bytes` of a body were read: the object's, or an error page's or a
    /// redirect's read so that its connection is reused.
    fn received(&self, bytes: u64);
    /// The headers of the answer that gives the object have arrived, after
    /// any redirect: its body follows, of `length` bytes when they say so. An
    /// error page is no such answer.
    fn answered(&self, length: Option<u64>);
    /// Asked after each read of a body: whether the rest of it is to be read.
    /// If not, the call fails, for no fault of the server.
    fn goes_on(&self) -> bool {
        true
    }
}

/// Observes nothing.
impl Observer for () {
    fn sent(&self) {}
    fn replied(&self) {}
    fn not_sent(&self) {}
    fn led_on(&self) {}
    fn received(&self, _: u64) {}
    fn answered(&self, _: Option<u64>) {}
}

/// An HTTP client shared by every remote source of a run, and by any number
/// of threads. It keeps connections open across requests (IO-7) and counts
/// those it opens, per host (IO-13).
pub struct HttpClient {
    agent: Agent,
    proxies: Proxies,
    opened: Arc<Mutex<BTreeMap<String, u64>>>,
    clock: Clock,
    limits: Limits,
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
            .timeout_recv_response(Some(settings.headers_timeout))
            // IO-7: the pool keeps as many idle connections as the ceiling of
            // IO-6 lets be busy at once, per host and in all.
            .max_idle_connections(settings.scheduler.ceiling())
            .max_idle_connections_per_host(settings.scheduler.ceiling())
            .build();
        // The chain of `ureq`'s `DefaultConnector` (proxy tunnel, socket,
        // TLS), with the meter of `meter` on the socket, below TLS. It leaves
        // out the two links of that chain that only panic on what lasrust-io
        // never asks: a SOCKS proxy (refused in `proxy`) and TLS without its
        // provider (rustls is always compiled with `remote`).
        let chain =
            ().chain(ConnectProxyConnector::default())
                .chain(TcpConnector::default())
                .chain(MeteringConnector)
                .chain(RustlsConnector::default());
        let opened = Arc::new(Mutex::new(BTreeMap::new()));
        let connector = CountingConnector {
            inner: chain,
            opened: Arc::clone(&opened),
        };
        Ok(Self {
            agent: Agent::with_parts(config, connector, NamingResolver::default()),
            proxies,
            opened,
            clock: Arc::new(Instant::now),
            limits: Limits {
                min_rate: settings.min_body_rate,
                window: settings.body_rate_window,
                overhead: settings.answer_overhead,
            },
        })
    }

    /// GETs `range` of `url`, or the whole object when `range` is `None`,
    /// in one attempt. An empty range makes no request.
    ///
    /// The answer to a ranged request must be 206 with a `Content-Range`
    /// that starts where the range does, and a body of that length, of which
    /// no more is read; a range that runs past the end of the object is
    /// answered up to the end, and one that starts at or after it with no
    /// bytes (416). A 200 answer to a ranged request is accepted only when
    /// the range starts at 0 and the whole object, of a known length, fits
    /// in it: the whole object was then asked for. An answer encoded with a
    /// `Content-Encoding` other than `identity` is refused (IO-15).
    pub fn get(&self, url: &Url, range: Range<u64>) -> Result<Answer, Error> {
        self.get_with(url, &Asked::Range(range), &RequestOptions::default())
    }

    /// Requests a whole object with GET, once, as [`get`](Self::get) requests
    /// a range: a 200 answer, of at most `most` bytes. A longer object is a
    /// final error (EN-42): its body is not read when its `Content-Length`
    /// says so, and is left after `most` bytes and one more when it does not.
    pub fn get_whole(&self, url: &Url, most: u64) -> Result<Answer, Error> {
        self.get_with(url, &Asked::Whole { most }, &RequestOptions::default())
    }

    /// [`HttpClient::get`] with the deviations of `options`.
    pub(crate) fn get_with(
        &self,
        url: &Url,
        asked: &Asked,
        options: &RequestOptions,
    ) -> Result<Answer, Error> {
        self.get_observed(url, asked, options, &())
    }

    /// [`HttpClient::get_with`], telling `observer` of each request sent and
    /// of the bytes of each body read. The body is read to its end inside
    /// the call, on the calling thread, whose meter bounds it (D33).
    pub(crate) fn get_observed(
        &self,
        url: &Url,
        asked: &Asked,
        options: &RequestOptions,
        observer: &dyn Observer,
    ) -> Result<Answer, Error> {
        match self.request(url, asked, options, observer)? {
            Reply::Answer(answer) => Ok(answer),
            Reply::Refused(refused) => Err(Error::Request {
                url: Box::new(url.clone()),
                range: asked.range(),
                failure: refused.failure(),
                cause: format!("the server answered {}", refused.status_text()),
            }),
        }
    }

    /// [`HttpClient::get_observed`], whose answer may be a refusal when
    /// `options` keep them.
    pub(crate) fn request(
        &self,
        url: &Url,
        asked: &Asked,
        options: &RequestOptions,
        observer: &dyn Observer,
    ) -> Result<Reply, Error> {
        if let Asked::Range(range) = asked
            && range.end <= range.start
        {
            return Ok(Reply::Answer(Answer {
                bytes: Vec::new(),
                length: None,
                redirected: false,
                stamp: Stamp::default(),
            }));
        }
        let fail = |failure, cause| Error::Request {
            url: Box::new(url.clone()),
            range: asked.range(),
            failure,
            cause,
        };
        let mut target = url.clone();
        let mut headers = options.headers.as_slice();
        let mut hops = 0;
        // Whether the URL given, or one that a redirect led to, has a query
        // string, which may be a signature that expires (D154).
        let mut signed = false;
        loop {
            signed |= target.has_query();
            let outcome = self.attempt(&target, asked, headers, options, observer);
            let after = |cause: String| match hops {
                0 => cause,
                _ => format!("{cause} (after a redirect to {target})"),
            };
            match outcome {
                Ok(Outcome::Answer(answer)) => {
                    return Ok(Reply::Answer(Answer {
                        redirected: hops > 0,
                        ..answer
                    }));
                }
                Ok(Outcome::Refused(refused)) => return Ok(Reply::Refused(refused)),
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
                    observer.led_on();
                    headers = &[];
                    hops += 1;
                }
                Ok(Outcome::Status(status)) => {
                    let cause = format!("the server answered {}", status_text(status));
                    let (failure, cause) = match status {
                        400 | 401 | 403 if signed => (Failure::Final, cause + LINK_EXPIRED),
                        _ => (status_failure(status), cause),
                    };
                    return Err(fail(failure, after(cause)));
                }
                Err((failure, cause)) => return Err(fail(failure, after(cause))),
            }
        }
    }

    /// One request, without following a redirect.
    fn attempt(
        &self,
        url: &Url,
        asked: &Asked,
        headers: &[(String, String)],
        options: &RequestOptions,
        observer: &dyn Observer,
    ) -> Result<Outcome, (Failure, String)> {
        let mut request = self.agent.get(url.request_uri());
        if let Asked::Range(range) = asked {
            let value = format!("bytes={}-{}", range.start, range.end - 1);
            request = request.header(header::RANGE, value);
        }
        if options.fresh {
            request = request.header(header::CACHE_CONTROL, "no-cache");
        }
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let proxy = if options.use_proxy {
            self.proxies.for_url(url)
        } else {
            None
        };
        let call = Call::start(Arc::clone(&self.clock), self.limits);
        observer.sent();
        let response = match proxy {
            // A configuration for this request alone, a copy of the agent's
            // with a proxy. Its connections share the pool, where the proxy
            // is part of the key.
            Some(proxy) => request.config().proxy(Some(proxy.clone())).build().call(),
            None => request.call(),
        }
        .map_err(|error| {
            if is_of_this_machine(&error) {
                observer.not_sent();
            } else if !is_silence(&error) {
                observer.replied();
            }
            let is_of_tunnel = matches!(error, ureq::Error::ConnectProxyFailed(_));
            let (failure, mut cause) = classify(error);
            let is_refused = is_of_tunnel && failure == Failure::Final && cause != PASSWORD_ASKED;
            if is_refused && !url.is_https() {
                cause.push_str(&plain_tunnel(url.port()));
            }
            (failure, cause)
        })?;
        observer.replied();

        call.body_starts();
        let status = response.status().as_u16();
        let before_1_1 = response.version() < ureq::http::Version::HTTP_11;
        let head = Head::of(response.headers());
        let body = response.into_body();
        let limits = &self.limits;
        let read =
            |body, limit, expected| body::read(&call, limits, observer, body, limit, expected);
        let drain = |body| {
            body::drain(
                &call,
                limits,
                observer,
                body,
                head.content_length,
                MAX_DRAINED,
            )
        };
        // S3 frames the body of a refusal with chunks, so it is read to its
        // end, not only when a length announces it, or to the limit. The body
        // says what the refusal is about: one that is lost on the way fails
        // the request as any lost body does, and is asked for again.
        let refuse = |body| {
            let limit = MAX_REFUSAL as u64;
            let body = read(body, limit, 0).map_err(|(failure, cause)| {
                let status = status_text(status);
                (
                    failure,
                    format!("{cause}, in the body of the answer {status}"),
                )
            })?;
            Ok(Outcome::Refused(Refused {
                status,
                bucket_region: head.bucket_region.clone(),
                body,
            }))
        };
        let final_failure = |cause: &str| (Failure::Final, cause.to_string());
        // The body of these is not read when its bytes are not those of the
        // object. Any other status says what it says, whatever its body.
        if matches!(status, 200 | 206) {
            if head.chunked && before_1_1 {
                // HTTP/1.0 has no chunks: `ureq` takes their framing for the
                // body (RFC 9112, section 6.1: such an answer is faulty).
                return Err(final_failure("an HTTP/1.0 answer sent in chunks"));
            }
            if let Some(encoding) = &head.content_coding {
                let cause = format!(
                    "the answer is encoded with {encoding}, which was not asked for: its \
                     bytes are not those of the object"
                );
                return Err((Failure::Final, cause));
            }
            if let Some(coding) = &head.transfer_coding {
                let cause = format!(
                    "the answer is sent with the transfer coding {coding}: its bytes are \
                     not those of the object"
                );
                return Err((Failure::Final, cause));
            }
            observer.answered(head.content_length);
        }
        match (status, asked) {
            (206, Asked::Range(range)) => {
                let content_range = head
                    .content_range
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
                let length = (last - first).saturating_add(1);
                if let Some(content_length) = head.content_length
                    && content_length != length
                {
                    let cause = format!(
                        "the answer's Content-Length, {content_length} bytes, contradicts its \
                         Content-Range, {length} bytes"
                    );
                    return Err((Failure::Final, cause));
                }
                // One byte more than the range shows a body longer than it,
                // without reading the rest, which may never end.
                let bytes = read(body, length.saturating_add(1), length)?;
                let read = bytes.len() as u64;
                if read > length {
                    let cause =
                        format!("the body is longer than its Content-Range, {length} bytes");
                    return Err((Failure::Final, cause));
                }
                if read < length {
                    return Err(if head.framed {
                        let cause = format!(
                            "the body ends after {read} bytes, short of its Content-Range, \
                             {length} bytes"
                        );
                        (Failure::Final, cause)
                    } else {
                        let cause = format!(
                            "the connection ended after {read} bytes of the {length} of the \
                             Content-Range"
                        );
                        (Failure::ConnectionLost, cause)
                    });
                }
                Ok(Outcome::Answer(Answer {
                    bytes,
                    length: total,
                    redirected: false,
                    stamp: head.stamp,
                }))
            }
            (200, Asked::Range(range)) => match head.content_length {
                Some(length) if range.start == 0 && length <= range.end => {
                    let bytes = read(body, length.saturating_add(1), length)?;
                    Ok(Outcome::Answer(Answer {
                        length: Some(bytes.len() as u64),
                        bytes,
                        redirected: false,
                        stamp: head.stamp,
                    }))
                }
                // The body is not read: it may be large, and the connection
                // is closed instead.
                _ => Err(final_failure(
                    "the server ignores Range: it answered 200 with the whole object",
                )),
            },
            (416, Asked::Range(range)) => {
                match head.content_range.as_deref().and_then(ContentRange::parse) {
                    Some(ContentRange::Unsatisfied { total }) if range.start >= total => {
                        drain(body);
                        Ok(Outcome::Answer(Answer {
                            bytes: Vec::new(),
                            length: Some(total),
                            redirected: false,
                            stamp: Stamp::default(),
                        }))
                    }
                    _ if options.keep_refusals => refuse(body),
                    _ => {
                        drain(body);
                        // Of the run (D149): a range that starts within the
                        // length known is there, or the object changed, and
                        // without a length nothing tells which.
                        let cause = "the server answered 416 to a range that it does not show \
                                     to be past the end of the object";
                        Err((Failure::Final, cause.to_string()))
                    }
                }
            }
            (200, &Asked::Whole { most }) => {
                let too_long = |length: String| {
                    let cause = format!(
                        "the object is {length} bytes long, more than the {most} bytes that are \
                         read of it at most"
                    );
                    (Failure::TooLong, cause)
                };
                if let Some(length) = head.content_length
                    && length > most
                {
                    // The body is not read, and the connection is closed.
                    return Err(too_long(length.to_string()));
                }
                let bytes = read(
                    body,
                    most.saturating_add(1),
                    head.content_length.unwrap_or(0),
                )?;
                if bytes.len() as u64 > most {
                    return Err(too_long(format!("at least {}", bytes.len())));
                }
                // Without Content-Length or chunks, the end of the body is the
                // end of the connection, which a cut connection also is: the
                // body is taken, but its length is not the object's.
                let length = head.framed.then_some(bytes.len() as u64);
                Ok(Outcome::Answer(Answer {
                    bytes,
                    length,
                    redirected: false,
                    stamp: head.stamp,
                }))
            }
            (206, Asked::Whole { .. }) => {
                Err(final_failure("a 206 answer to a request without Range"))
            }
            _ if options.keep_refusals && !options.follow_redirects => refuse(body),
            (301 | 302 | 303 | 307 | 308, _) => {
                drain(body);
                Ok(Outcome::Redirect(status, head.location))
            }
            _ => {
                drain(body);
                Ok(Outcome::Status(status))
            }
        }
    }

    /// The connections opened so far, per host and port, `host:port`: those
    /// established and ready for requests, TCP, then TLS and a proxy's
    /// tunnel when there are. A connection whose handshake or tunnel failed
    /// is not counted, and one through a proxy counts for the host it
    /// reaches (IO-13).
    pub fn connections_opened(&self) -> BTreeMap<String, u64> {
        self.opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Shuts the client down for good, interrupting its requests: every
    /// connection it holds is closed, idle or in use, so that a request
    /// blocked on a read or a write, a TLS handshake or a proxy's tunnel
    /// among them, fails at once; later requests fail at once too. On
    /// Windows the shutdown of a socket does not wake a read blocked on it:
    /// that read fails once the server closes its side, as one does that
    /// reads the connection, and at the latest at the read timeout (IO-8).
    /// Name resolution and a TCP connect in progress are not interrupted:
    /// they end within their timeouts (IO-8). This is `ureq`'s
    /// `Agent::shutdown`, which reaches the sockets that its TCP connector
    /// registers, below the meter and TLS.
    pub fn shutdown(&self) {
        self.agent.clone().shutdown();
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
    /// A refusal that is kept.
    Refused(Refused),
    /// Any other status, which gives nothing of the object.
    Status(u16),
}

/// The headers of an answer that the client reads.
struct Head {
    /// `Content-Length`, unless chunks frame the body.
    content_length: Option<u64>,
    content_range: Option<String>,
    location: Option<String>,
    stamp: Stamp,
    /// `x-amz-bucket-region`, where S3 says which region a bucket is in.
    bucket_region: Option<String>,
    /// The first content coding other than `identity`, of any
    /// `Content-Encoding` header.
    content_coding: Option<String>,
    /// The first transfer coding other than `chunked`, of any
    /// `Transfer-Encoding` header: `ureq` removes the chunks and nothing
    /// else, so the bytes would not be those of the object.
    transfer_coding: Option<String>,
    /// Whether `Content-Length` or chunks mark the end of the body, so that
    /// a connection that ends early is told from a body that is complete.
    framed: bool,
    /// Whether the answer says that chunks frame the body.
    chunked: bool,
}

impl Head {
    fn of(headers: &HeaderMap) -> Self {
        let value = |name| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
        };
        // Every value of every header of the name, split at its commas.
        let codings = |name| -> Vec<String> {
            headers
                .get_all(name)
                .iter()
                .flat_map(|value| {
                    String::from_utf8_lossy(value.as_bytes())
                        .split(',')
                        .map(|coding| coding.trim().to_ascii_lowercase())
                        .filter(|coding| !coding.is_empty())
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let transfer = codings(header::TRANSFER_ENCODING);
        let chunked = transfer.iter().any(|coding| coding == "chunked");
        let content_length = value(header::CONTENT_LENGTH)
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|_| !chunked);
        Self {
            chunked,
            framed: chunked || content_length.is_some(),
            content_length,
            content_range: value(header::CONTENT_RANGE).map(str::to_string),
            location: value(header::LOCATION).map(str::to_string),
            stamp: Stamp::of(value(header::ETAG), value(header::LAST_MODIFIED)),
            bucket_region: headers
                .get("x-amz-bucket-region")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string),
            content_coding: codings(header::CONTENT_ENCODING)
                .into_iter()
                .find(|coding| coding != "identity"),
            transfer_coding: transfer
                .into_iter()
                .find(|coding| coding != "chunked" && coding != "identity"),
        }
    }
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

/// What the message of a 400, 401 or 403 adds for a URL with a query string,
/// which it does not show. Any of the three may be what a server says of a
/// signature that has expired, so that a 403 leaves open there whether the
/// object may be read (D154).
const LINK_EXPIRED: &str = ": the URL has a query string, and when that is a signature it may \
                            have expired: get a new link and run again";

/// The kind of failure of a status that is not a success (IO-9, IO-17), for a
/// URL without a query string (D154).
fn status_failure(status: u16) -> Failure {
    match status {
        429 | 503 => Failure::Throttled,
        408 | 500 | 502 | 504 => Failure::TransientStatus,
        404 | 410 => Failure::NotFound,
        403 => Failure::Refused,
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
            let cause = match timeout {
                ureq::Timeout::Resolve => "timed out resolving the name of the host",
                ureq::Timeout::Connect => "timed out opening the connection",
                ureq::Timeout::RecvResponse => "the headers of the answer did not arrive in time",
                ureq::Timeout::PerWrite | ureq::Timeout::SendRequest | ureq::Timeout::SendBody => {
                    "timed out sending the request"
                }
                _ => "timed out waiting for a byte of the answer",
            };
            (Failure::Timeout, cause.to_string())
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
            use io::ErrorKind as K;
            let (failure, what) = match error.kind() {
                K::TimedOut | K::WouldBlock => (Failure::Timeout, "the connection timed out"),
                K::ConnectionRefused => (Failure::ConnectFailed, "the connection was refused"),
                K::HostUnreachable | K::NetworkUnreachable | K::NetworkDown => {
                    (Failure::ConnectFailed, "the host cannot be reached")
                }
                K::AddrNotAvailable => (Failure::ConnectFailed, "the address is not available"),
                K::ConnectionReset => (Failure::ConnectionLost, "the connection was reset"),
                K::ConnectionAborted => (Failure::ConnectionLost, "the connection was aborted"),
                K::UnexpectedEof => (
                    Failure::ConnectionLost,
                    "the connection ended before the answer was complete",
                ),
                K::BrokenPipe => (
                    Failure::ConnectionLost,
                    "the connection was closed while the request was sent",
                ),
                _ => (Failure::ConnectionLost, "the connection failed"),
            };
            let cause = match error.raw_os_error() {
                Some(code) => format!("{what} (os error {code})"),
                None => what.to_string(),
            };
            (failure, cause)
        }
        E::HostNotFound => (
            Failure::ConnectFailed,
            "the name of the host could not be resolved".into(),
        ),
        E::ConnectionFailed => (Failure::ConnectFailed, "the connection failed".into()),
        E::ConnectProxyFailed(reason) => proxy_failure(&reason),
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

/// Whether an error of a request, met before the headers of an answer were
/// read, says that the server gave none (D168): its name was not resolved, no
/// connection was opened to it, by a proxy neither, TLS was not agreed on, or
/// the time ended or the connection was lost before the headers were complete.
/// Any other is of an answer, or of the client.
fn is_silence(error: &ureq::Error) -> bool {
    use ureq::Error as E;
    match error {
        E::Io(_) => !is_of_this_machine(error),
        E::Timeout(_)
        | E::HostNotFound
        | E::ConnectionFailed
        | E::ConnectProxyFailed(_)
        | E::Rustls(_)
        | E::Tls(_) => true,
        _ => false,
    }
}

/// Whether this machine has no descriptor left for a connection, which says
/// nothing of the server.
fn is_of_this_machine(error: &ureq::Error) -> bool {
    /// `ENFILE` and `EMFILE`; `WSAEMFILE`.
    const NONE_LEFT: &[i32] = if cfg!(windows) { &[10024] } else { &[23, 24] };
    matches!(error, ureq::Error::Io(error)
        if error.raw_os_error().is_some_and(|code| NONE_LEFT.contains(&code)))
}

/// A proxy that did not open its tunnel. `ureq` gives it only as text,
/// "proxy server responded {status}/{reason}" or "proxy server did not
/// respond" (`unversioned/transport/connect.rs` of `ureq` 3.6.0), which is
/// read here: the pin of QR-12 keeps it, and
/// `proxies::a_proxy_that_refuses_the_tunnel` of the remote tests, which a
/// real proxy refuses, fails if it changes. A refusal (4xx) is final, 407
/// asking for credentials; the statuses that IO-9 retries stay transient.
fn proxy_failure(reason: &str) -> (Failure, String) {
    let status = reason
        .strip_prefix("proxy server responded ")
        .and_then(|rest| rest.split('/').next())
        .and_then(|status| status.parse::<u16>().ok());
    match status {
        Some(407) => (Failure::Final, PASSWORD_ASKED.into()),
        Some(status @ 400..=499) => (
            Failure::Final,
            format!("the proxy refused the tunnel ({})", status_text(status)),
        ),
        Some(status @ (500 | 502 | 503 | 504)) => (
            Failure::ConnectFailed,
            format!(
                "the proxy could not open the tunnel ({})",
                status_text(status)
            ),
        ),
        Some(status) => (
            Failure::Final,
            format!(
                "the proxy did not open the tunnel ({})",
                status_text(status)
            ),
        ),
        None => (
            Failure::ConnectFailed,
            "the proxy closed the connection without answering".into(),
        ),
    }
}

const PASSWORD_ASKED: &str =
    "the proxy asks for authentication (407 Proxy Authentication Required)";

/// What helps when a proxy refuses the tunnel for an `http` address (D414), whose host
/// the message names already. Empty for the port that proxies allow.
fn plain_tunnel(port: u16) -> String {
    if port == 443 {
        return String::new();
    }
    format!(
        "; lasrust asks for a tunnel for http addresses too, here to port {port}, and many \
         proxies allow port 443 only: use the https address if there is one, or name the host \
         in NO_PROXY if it can be reached without the proxy"
    )
}

/// `ureq`'s resolver, whose failures to resolve a name are reported as such.
/// The standard library gives them as I/O errors of no kind, which would
/// read as a lost connection.
///
/// With a timeout `ureq` looks up on a thread of its own, which nobody waits
/// for once it has answered. An address needs no lookup and gets no thread.
#[derive(Debug, Default)]
struct NamingResolver(DefaultResolver);

impl Resolver for NamingResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        mut timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.parse::<IpAddr>().is_ok() {
            timeout.after = ureq::unversioned::transport::time::Duration::NotHappening;
        }
        match self.0.resolve(uri, config, timeout) {
            Err(ureq::Error::Io(_)) => Err(ureq::Error::HostNotFound),
            resolved => resolved,
        }
    }
}

/// `ureq`'s connector, counting the connections it opens. `ureq` calls the
/// connector only when its pool has no idle connection for the request, so
/// each transport it returns is a new connection, established: TCP, then
/// TLS and a proxy's tunnel when there are.
///
/// To reach a CONNECT proxy, `ureq` calls the connector again from inside
/// that call, on the same thread, for the connection to the proxy, which
/// then carries the tunnel. Only the outer call is counted, so a connection
/// through a proxy counts once, for the host it reaches.
#[derive(Debug)]
struct CountingConnector<C> {
    inner: C,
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

impl<C: Connector<()>> Connector<()> for CountingConnector<C> {
    type Out = C::Out;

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

/// Learns in `known` the length of the object at `url` that an answer of
/// `given` bytes to a read of `range`, or of the whole object, gives, or fails
/// when it differs from the one learned before: the object changed while it was
/// read (IO-1). An answer to a range that gives no length contradicts the known
/// one by fewer bytes than the range has inside the object: a 206 that ends
/// early, or a 416 of S3 that does not say the size (IO-15). The answer to a
/// whole read whose end only the end of the connection marks gives none either:
/// a body longer than the known length says that the object changed, and a
/// shorter one that the connection ended early, which is transient (IO-9).
pub(crate) fn learn(
    url: &Url,
    known: &OnceLock<u64>,
    length: Option<u64>,
    given: u64,
    range: Option<Range<u64>>,
) -> Result<(), Error> {
    let changed = |cause: String| Error::Request {
        url: Box::new(url.clone()),
        range: range.clone(),
        failure: Failure::Final,
        cause: format!("the object changed while it was read: {cause}"),
    };
    if let Some(length) = length {
        let known = *known.get_or_init(|| length);
        if known != length {
            let cause = format!("it was {known} bytes long and is now {length}");
            return Err(changed(cause));
        }
        return Ok(());
    }
    let Some(&known) = known.get() else {
        return Ok(());
    };
    match &range {
        Some(range) => {
            let expected = range.end.min(known).saturating_sub(range.start);
            if given < expected {
                return Err(changed(format!(
                    "it was {known} bytes long, and the server now gives {given} bytes of a \
                     range that has {expected}"
                )));
            }
        }
        None if given > known => {
            let cause = format!("it was {known} bytes long and is now {given}");
            return Err(changed(cause));
        }
        None if given < known => {
            return Err(Error::Request {
                url: Box::new(url.clone()),
                range,
                failure: Failure::ConnectionLost,
                cause: format!(
                    "the connection ended after {given} bytes of the {known} of the object"
                ),
            });
        }
        None => {}
    }
    Ok(())
}

/// An `http` or `https` object, read through the HTTP client directly (IO-1):
/// each read is one request of one attempt, made on the calling thread,
/// without the limit of requests in flight, the retries, the cache of
/// metadata or the counters of the I/O scheduler. A run reads remote
/// objects through the scheduler, which [`ByteSources`](crate::ByteSources)
/// opens them with. The length is learned from the first answer that gives
/// it, never from a request of its own, and an answer that gives another
/// length later is an error: the object changed while it was read.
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

    /// Learns the length an answer gives, or fails when it differs from
    /// the one learned before.
    fn learn(&self, answer: &Answer, range: Option<Range<u64>>) -> Result<(), Error> {
        let given = answer.bytes.len() as u64;
        learn(&self.url, &self.length, answer.length, given, range)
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
        let answer = self.client.get(&self.url, range.clone())?;
        self.learn(&answer, Some(range))?;
        Ok(answer.bytes)
    }

    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        let answer = self.client.get_whole(&self.url, most)?;
        self.learn(&answer, None)?;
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
mod tests;
