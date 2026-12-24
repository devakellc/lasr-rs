//! The I/O counters of a run (IO-13), which the run report prints (EN-49).
//! They exist in every build; without the feature `remote` they stay empty.

use std::collections::BTreeMap;
use std::time::Duration;

/// The counters of IO-13 for the reads of one kind, metadata or point data,
/// of one host or of all hosts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Counts {
    /// HTTP requests sent: every attempt, first or retried, and every
    /// redirect followed. A request may carry several ranges merged into one
    /// (IO-10), and is counted once. An attempt counts when it is made,
    /// whether or not it reached the server: this can exceed what servers
    /// saw by the attempts that could not connect and those still on their
    /// way when the counts are read.
    pub requests: u64,
    /// Bytes of the bodies of answers, counted as each read of a body
    /// returns: the bytes of the object, those of attempts that failed
    /// later, the gaps between merged ranges, and the short pages of error
    /// answers and redirects that are read so that their connection is
    /// reused. Headers, chunk framing and TLS records are not counted, nor
    /// a body the client does not read (an answer refused before its body,
    /// an unused page longer than 64 KiB, whose connection is closed): this
    /// can be less than what servers sent, by such bodies and by bytes
    /// still on their way when the counts are read.
    pub bytes: u64,
    /// Attempts made after a transient failure (IO-9): the attempts of each
    /// read beyond its first.
    pub retries: u64,
    /// Throttling answers: 429 and 503 (IO-6).
    pub throttled: u64,
    /// Read units fetched again after the cache of read units dropped them
    /// (IO-12), as that cache tells with `ByteSources::fetched_again`.
    pub refetched: u64,
    /// Requests of point data stopped while their body arrived, and made again
    /// later, since more had arrived than may be held (IO-14). The bytes that
    /// they had received are in `bytes`.
    pub stopped: u64,
    /// The time requests waited in the scheduler without being in flight,
    /// summed over requests: for a place under the limit of requests in
    /// flight (IO-6), for the back-off before a retry (IO-9), and while the
    /// bytes not taken by readers held them back (IO-14). A wait ends when
    /// the attempt it precedes starts, or when the request is dropped,
    /// nobody waiting for it any more, or cancelled; the counts also hold
    /// the waits still going on, up to the moment they are read. This is
    /// not the time of a request in flight, which the bounds of IO-8 limit.
    pub waiting: Duration,
}

impl Counts {
    /// Adds `other` to these counts.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn add(&mut self, other: &Self) {
        self.requests += other.requests;
        self.bytes += other.bytes;
        self.retries += other.retries;
        self.throttled += other.throttled;
        self.refetched += other.refetched;
        self.stopped += other.stopped;
        self.waiting += other.waiting;
    }
}

/// The counters of one host, or of all hosts: metadata and point data apart
/// (IO-13), and the connections opened, which one connection serving both
/// kinds cannot split.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HostCounts {
    /// The counters of reads of metadata.
    pub metadata: Counts,
    /// The counters of reads of point data.
    pub points: Counts,
    /// Connections opened: established and ready for requests, TCP, then
    /// TLS and a proxy's tunnel when there are (IO-13). Through a proxy, a
    /// connection counts for the host it reaches.
    pub connections: u64,
}

/// The I/O counters of a run (IO-13), per host and in total.
///
/// A host is named `host:port`, the port being the default of the scheme
/// when the URL gives none. Requests, bytes, retries, throttling answers,
/// read units fetched again and time waiting are counted for the host of the
/// URL that a read names, even when a redirect, or the region that an S3
/// bucket reports, leads to another host; connections are counted for the host
/// they reach, as they are opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct IoCounts {
    /// The counters of each host.
    pub hosts: BTreeMap<String, HostCounts>,
    /// The sum of the counters of every host.
    pub total: HostCounts,
}
