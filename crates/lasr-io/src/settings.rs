//! Settings of remote access, with the defaults of the specification
//! (IO-7, IO-8; OQ-6: a default that the specification gives as a number is
//! a setting).

use std::time::Duration;

/// Settings of the HTTP client. They exist in every build, so that a
/// configuration reads the same with and without the feature `remote`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpSettings {
    /// The longest wait for the name of a host to be resolved (IO-8).
    /// Default 10 s. Through a proxy, the proxy resolves the name, and the
    /// proxy's own name counts against the connection timeout.
    pub resolve_timeout: Duration,
    /// The longest wait for a connection to open: TCP, then the TLS
    /// handshake and the tunnel of a proxy, which `ureq` counts as part of
    /// connecting (IO-8). Default 10 s.
    pub connect_timeout: Duration,
    /// The longest wait for a byte of an answer while a request is in
    /// progress: an idle read timeout (IO-8). Default 30 s. It also bounds
    /// each write, so that no request can block for ever.
    pub read_timeout: Duration,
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
            idle_connections: 64,
        }
    }
}
