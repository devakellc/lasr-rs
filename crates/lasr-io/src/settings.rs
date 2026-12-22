//! Settings of remote access, with the defaults of the specification
//! (IO-7, IO-8 and D33; OQ-6: a default that the specification gives as a
//! number is a setting).

use std::time::Duration;

/// Settings of the HTTP client. They exist in every build, so that a
/// configuration reads the same with and without the feature `remote`.
///
/// Together they bound every request in time (IO-8): name resolution and
/// connection have their timeouts; then the headers of the answer must
/// arrive within `headers_timeout`, no read may wait longer than
/// `read_timeout`, and the bytes that arrive from the network for the body
/// must keep up `min_body_rate` over each `body_rate_window`, while what the
/// answer sends beyond its body stays within `answer_overhead` and a quarter
/// of the body.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpSettings {
    /// The longest wait for the name of a host to be resolved (IO-8).
    /// Default 10 s. Through a proxy, the proxy resolves the name of the
    /// host, and the proxy's own name counts against the connection timeout.
    pub resolve_timeout: Duration,
    /// The longest wait for a connection to open: TCP, then the TLS
    /// handshake and the tunnel of a proxy, which `ureq` counts as part of
    /// connecting (IO-8). Default 10 s.
    pub connect_timeout: Duration,
    /// The longest wait of one read or one write while a request is in
    /// progress: an idle timeout (IO-8). Default 30 s. It bounds each read,
    /// not the answer: a server that sends a byte now and then passes it.
    pub read_timeout: Duration,
    /// The longest wait for the whole headers of an answer, from the end of
    /// the request (D33). Default 30 s.
    pub headers_timeout: Duration,
    /// The lowest rate of a body, in bytes per second (D33), counted on the
    /// bytes that arrive from the network: chunk framing, trailers and TLS
    /// records count, whether they give body or not. Default 1,024: a body
    /// that receives fewer than `min_body_rate` times the seconds of
    /// `body_rate_window` bytes in one window fails with a timeout.
    pub min_body_rate: u64,
    /// The window over which the rate of a body is measured (D33). Default
    /// 60 s. The windows follow each other from the end of the headers.
    pub body_rate_window: Duration,
    /// The bytes an answer may send beyond its body, besides a quarter of
    /// the body (IO-15): chunk framing, trailers, TLS records, counted from
    /// the first read from the socket after the headers. Default 1 MiB, past
    /// which the request fails as final. Framing that costs a quarter of
    /// what it frames or less always passes; on large bodies, chunks of
    /// fewer than about 24 bytes and TLS records of fewer than about 88
    /// bytes cost more and are refused, which a larger value allows.
    pub answer_overhead: u64,
    /// The idle connections kept open for reuse, per host and in all (IO-7).
    /// Default 64, the ceiling of the requests in flight of IO-6: no more
    /// connections than that are ever busy at once, so none is closed that
    /// could be used again.
    pub idle_connections: usize,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            resolve_timeout: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(30),
            headers_timeout: Duration::from_secs(30),
            min_body_rate: 1024,
            body_rate_window: Duration::from_secs(60),
            answer_overhead: 1 << 20,
            idle_connections: 64,
        }
    }
}
